use super::*;
use crate::backend::{ConnState, ConnectSpec, Connector, ConnectorFactory, REMOTE_REPOS};
use gitvolt_core::error::GbError;
use gitvolt_core::updates::agent::{AgentDownloads, AgentPins, AgentTarget};
use gitvolt_remote::bootstrap::{AgentFolder, Progress};
use gitvolt_remote::frame::{Inbox, Kind, put_frame, read_frame};
use gitvolt_remote::{AgentClient, Hello, PROTOCOL, RemoteFacts};
use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use std::prelude::v1::test;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, DuplexStream};

mod waiting;

const SSH_CONFIG: &str = "# A fictional machine's config
Host devbox
    HostName devbox.example.test
    User ada
Host build-01 build-02 *.internal !gateway
  Port 2222
host=jump # the jump host
Match host foo
Host \"quoted\"
Host devbox
";

#[test]
fn the_ssh_config_hosts_are_its_host_lines_without_patterns() {
    assert_eq!(ssh_config_hosts(SSH_CONFIG), ["devbox", "build-01", "build-02", "jump", "quoted"]);
    assert!(ssh_config_hosts("").is_empty());
    assert_eq!(container_names("web-1\n\ndb-1\n"), ["web-1", "db-1"]);
}

fn fields(transport: RemoteTransport, target: &str, path: &str) -> Fields {
    let mut f = Fields { transport, path: path.into(), keep: true, ..Default::default() };
    match transport {
        RemoteTransport::Ssh => f.host = target.into(),
        _ => f.container = target.into(),
    }
    f
}

#[test]
fn the_fields_are_checked_for_their_transport() {
    let f = fields(RemoteTransport::Ssh, "ada@build.example:2222", "/home/ada/shop");
    assert!(f.ready());
    assert_eq!(label_of(&f.transport().unwrap()), "ada@build.example:2222");
    assert_eq!(f.options(), BootOptions { folder: AgentFolder::Tmp, keep: true });

    let bad = fields(RemoteTransport::Ssh, "-oProxyCommand=x", "/home/ada/shop");
    assert!(bad.problem().unwrap().contains("isn't an SSH host"), "{:?}", bad.problem());
    assert!(!bad.ready());
    let relative = fields(RemoteTransport::Ssh, "devbox", "repos/shop");
    assert_eq!(relative.problem().as_deref(), Some("The path on the remote must be absolute (/… or ~/…)"));
    assert_eq!(fields(RemoteTransport::Ssh, "", "").problem(), None, "nothing typed, nothing said");
    assert!(!fields(RemoteTransport::Ssh, "devbox", "").ready(), "a path is needed");

    let mut d = fields(RemoteTransport::Docker, "dev-env", "/work/shop");
    d.user = "1000".into();
    assert_eq!(label_of(&d.transport().unwrap()), "1000@dev-env");
    assert!(d.ready());
    assert!(fields(RemoteTransport::Podman, "dev env", "/w").problem().unwrap().contains("container name"));
    assert!(!fields(RemoteTransport::Docker, "", "/w").has_target(), "the host field isn't the container's");

    d.folder = FolderPick::Runtime;
    d.keep = false;
    assert_eq!(d.options(), BootOptions { folder: AgentFolder::Runtime, keep: false });
    d.fallback = Some("cache".into());
    assert_eq!(d.options().folder, AgentFolder::Cache, "the fallback agreed to comes first");
    d.fallback = Some("/srv/agents".into());
    assert_eq!(d.options().folder, AgentFolder::Named("/srv/agents".into()));
    let saved = d.saved("/work/shop", 7);
    assert_eq!(
        saved,
        json!({"transport": "docker", "target": "dev-env", "user": "1000", "path": "/work/shop", "folder": "/srv/agents",
               "keep": false, "openedAt": 7})
    );
}

#[test]
fn the_steps_and_failures_say_what_to_do() {
    assert_eq!(step_text(&BootStep::Connecting), "Connecting…");
    assert!(step_text(&BootStep::Downloading { target: AgentTarget::LinuxX86_64 }).contains("for x86_64 machines"));
    assert!(
        step_text(&BootStep::Uploading { target: AgentTarget::LinuxAarch64, size: 4_000_000 }).contains("(3.8 MB,")
    );
    let spawn = BootError::Spawn { program: "ssh".into(), message: "No such file or directory".into() };
    assert_eq!(
        boot_error_text(&spawn, RemoteTransport::Ssh),
        "Couldn't run ssh: No such file or directory. Install OpenSSH's client (ssh), or check that it's on the PATH."
    );
    let shell = BootError::NoShell { message: String::new() };
    assert!(boot_error_text(&shell, RemoteTransport::Docker).ends_with("Use a container whose image has a shell."));
    let key = BootError::HostKey { message: "Host key verification failed.".into() };
    assert!(boot_error_text(&key, RemoteTransport::Ssh).contains("Connect once with ssh in a terminal"));
}

#[test]
fn the_profile_keeps_each_connection_once_newest_first_and_forgets_it() {
    let mut p = json!({});
    let a = fields(RemoteTransport::Ssh, "devbox", "/srv/shop").saved("/srv/shop", 1);
    let b = fields(RemoteTransport::Docker, "dev-env", "/work").saved("/work", 2);
    remember_connection(&mut p, a.clone());
    remember_connection(&mut p, b.clone());
    let mut again = a.clone();
    again["openedAt"] = json!(3);
    again["keep"] = json!(false);
    remember_connection(&mut p, again);
    let shown = connections_shown(&p);
    assert_eq!(shown.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["devbox:/srv/shop", "dev-env:/work"]);
    assert_eq!(shown[0].1["keep"], false, "the newest options");
    assert_eq!(saved_for(&p, RemoteTransport::Ssh, "devbox").unwrap()["keep"], false);
    assert!(saved_for(&p, RemoteTransport::Podman, "devbox").is_none());
    for i in 0..30 {
        remember_connection(&mut p, fields(RemoteTransport::Ssh, "devbox", "/r").saved(&format!("/r{i}"), 10 + i));
    }
    assert_eq!(p["remoteConnections"].as_array().unwrap().len(), MAX_CONNECTIONS);
    forget_connection(&mut p, &shown[1].1);
    assert!(connections_shown(&p).iter().all(|(t, _)| t != "dev-env:/work"));
}

/// A fictional machine: its agent answers the few requests a remote tab's start makes, and its starts can fail.
#[derive(Clone, Default)]
struct Machine {
    starts: Arc<Mutex<Vec<ConnectSpec>>>,
    /// Every start fails with this.
    fail: Arc<Mutex<Option<BootError>>>,
    /// The temp folder is mounted `noexec`: a start there fails, one in another folder doesn't.
    noexec: bool,
    /// Ends the agent running now: its pipe closes.
    drop_now: Arc<tokio::sync::Notify>,
    /// Whether each start was asked for by the user (a start by itself may not prompt).
    asked: Arc<Mutex<Vec<bool>>>,
    /// The machine wants a password: a start no one asked for fails as it would, refusing ssh's prompt.
    password: Arc<Mutex<bool>>,
}

impl Machine {
    fn starts(&self) -> usize {
        self.starts.lock().unwrap().len()
    }

    fn factory(&self) -> ConnectorFactory {
        let m = self.clone();
        Arc::new(move |spec: ConnectSpec, progress: Progress, failed| -> Connector {
            let m = m.clone();
            Arc::new(move |settings, calls, asked| {
                let (m, spec, progress, failed) = (m.clone(), spec.clone(), progress.clone(), failed.clone());
                Box::pin(async move {
                    m.starts.lock().unwrap().push(spec.clone());
                    m.asked.lock().unwrap().push(asked);
                    if !asked && *m.password.lock().unwrap() {
                        return Err(GbError::new(
                            gitvolt_core::error::GbErrorKind::AuthFailed,
                            crate::backend::NEEDS_CREDENTIAL,
                        ));
                    }
                    progress(BootStep::Connecting);
                    let fail = m.fail.lock().unwrap().clone().or_else(|| {
                        (m.noexec && spec.options.folder == AgentFolder::Tmp)
                            .then(|| BootError::NoExec { folder: "/tmp/gitvolt-1000".into() })
                    });
                    if let Some(e) = fail {
                        *failed.lock().unwrap() = Some(e.clone());
                        return Err(GbError::from(e));
                    }
                    progress(BootStep::Starting);
                    let (agent, app) = tokio::io::duplex(1 << 20);
                    tokio::spawn(serve(agent, m.drop_now.clone()));
                    let (r, w) = tokio::io::split(app);
                    let client = AgentClient::connect(r, w, settings, calls).await?;
                    Ok((client, None))
                })
            })
        })
    }
}

async fn serve(stream: DuplexStream, drop_now: Arc<tokio::sync::Notify>) {
    let (mut r, mut w) = tokio::io::split(stream);
    let facts = RemoteFacts {
        os: "linux".into(),
        arch: "x86_64".into(),
        git_version: Some("git version 2.50.0".into()),
        folder: None,
        folder_writable: true,
        folder_exec: true,
        pid: 1,
    };
    let hello = Hello { protocol: PROTOCOL, agent_version: "9.9.9".into(), facts };
    let mut wire = Vec::new();
    put_frame(&mut wire, Kind::Hello as u8, 0, &serde_json::to_vec(&hello).unwrap());
    if w.write_all(&wire).await.is_err() {
        return;
    }
    let mut inbox = Inbox::default();
    // This agent's ids, from 1 in the order it opens them, as a real one's.
    let mut ids: std::collections::HashMap<String, u32> = Default::default();
    loop {
        let frame = tokio::select! {
            f = read_frame(&mut r) => f,
            _ = drop_now.notified() => return,
        };
        let Ok(Some(frame)) = frame else { return };
        let Ok(Some(m)) = inbox.push(frame) else { continue };
        if m.kind != Kind::Request {
            continue;
        }
        let req: Value = serde_json::from_slice(&m.payload).unwrap_or_default();
        let path = req["params"]["path"].as_str().unwrap_or_default().to_string();
        let (kind, reply) = match req["method"].as_str().unwrap_or_default() {
            "openRepo" => {
                let name = path.rsplit('/').next().unwrap_or_default().to_string();
                let next = ids.len() as u32 + 1;
                let id = *ids.entry(path.clone()).or_insert(next);
                (Kind::Json, json!({"id": id, "name": name, "path": path, "worktree": path}))
            }
            "listFolders" => {
                let at = path.replacen('~', "/home/ada", 1);
                let folders = if at == "/home/ada" {
                    json!([{"name": "notes", "path": "/home/ada/notes", "repo": false},
                           {"name": "shop", "path": "/home/ada/shop", "repo": true}])
                } else {
                    json!([])
                };
                (Kind::Json, json!({"path": at, "parent": "/home", "folders": folders, "more": false}))
            }
            "peekRepo" if path.ends_with("/vendor/lib") => (Kind::Json, json!({"path": path})),
            "watchRepo" | "unwatchRepo" | "holdRepo" | "releaseRepo" | "releaseAll" | "unwatchAll" => {
                (Kind::Json, Value::Null)
            }
            _ => (Kind::Error, serde_json::to_value(GbError::other("not in this fake")).unwrap()),
        };
        let mut wire = Vec::new();
        put_frame(&mut wire, kind as u8, m.id, &serde_json::to_vec(&reply).unwrap());
        if w.write_all(&wire).await.is_err() {
            return;
        }
    }
}

/// A window with an Open tab, its profile loaded, remote repositories on, the backends starting `machine`'s agents.
fn open_tab(
    cx: &mut TestAppContext,
    machine: &Machine,
) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime, u32) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    let id = window
        .update(&mut cx, |v, _, cx| {
            v.profile = json!({ "id": "p", "recent": [] });
            v.settings = json!({ "remoteRepositories": true });
            v.api.set_connector_factory(machine.factory());
            v.open_blank_tab(cx)
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx, rt, id)
}

fn type_in(
    window: &WindowHandle<GitVolt>,
    cx: &mut VisualTestContext,
    id: u32,
    pick: fn(&RemoteForm) -> &Entity<TextInput>,
    text: &str,
) {
    let text = text.to_string();
    window
        .update(cx, |v, _, cx| {
            let input = pick(v.remote_form_mut(id).unwrap()).clone();
            input.update(cx, |i, cx| i.set_text(&text, cx));
        })
        .unwrap();
}

fn form<T>(
    window: &WindowHandle<GitVolt>,
    cx: &mut VisualTestContext,
    id: u32,
    read: impl FnOnce(&RemoteForm) -> T,
) -> T {
    window.update(cx, |v, _, _| read(v.remote_form_mut(id).expect("the Open tab"))).unwrap()
}

/// Waits (a few seconds at most) until the connection to `label` is in `want`.
fn wait_for(
    window: &WindowHandle<GitVolt>,
    cx: &mut VisualTestContext,
    rt: &tokio::runtime::Runtime,
    label: &str,
    want: fn(&ConnState) -> bool,
) {
    for _ in 0..500 {
        let state = window.read_with(cx, |v, _| v.api.state(label)).unwrap();
        if state.as_ref().is_some_and(want) {
            cx.run_until_parked();
            return;
        }
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
    }
    panic!("the connection to {label} never got there");
}

/// Each transport shows its own fields: SSH its host and the config's suggestions, a container its name and user.
#[gpui::test]
fn the_form_shows_the_fields_of_its_transport(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    window
        .update(&mut cx, |v, _, cx| {
            v.remote_form_mut(id).unwrap().hosts = ssh_config_hosts(SSH_CONFIG);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let at = |cx: &mut VisualTestContext, key: &str| cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key));
    assert!(at(&mut cx, "remote-host").is_some() && at(&mut cx, "remote-path").is_some());
    assert!(at(&mut cx, "remote-container").is_none());
    assert!(at(&mut cx, "remote-browse").is_some() && at(&mut cx, "remote-connect").is_some());

    // A suggestion fills the host.
    window.update(&mut cx, |v, _, cx| v.take_remote_suggestion(id, "build-01".into(), cx)).unwrap();
    assert_eq!(form(&window, &mut cx, id, |f| f.host.clone()).read_with(&cx, |i, _| i.text().to_string()), "build-01");

    window.update(&mut cx, |v, _, cx| v.set_remote_transport(id, RemoteTransport::Podman, cx)).unwrap();
    cx.run_until_parked();
    assert!(at(&mut cx, "remote-container").is_some() && at(&mut cx, "remote-user").is_some());
}

/// Connect: the steps show while it runs, the repository opens in the Open tab's place, a remote tab named for its
/// machine, and the profile remembers how it was reached; a second repository there shares the connection.
#[gpui::test]
fn connecting_opens_the_repository_in_the_open_tab_and_remembers_it(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    window
        .update(&mut cx, |v, _, cx| {
            let f = v.remote_form_mut(id).unwrap();
            f.keep = false;
            // A step of the start running now shows; one of an earlier start doesn't.
            f.busy = Some("Connecting…".into());
            f.attempt = 4;
            v.remote_progress(id, 4, &BootStep::Starting, cx);
            assert_eq!(v.remote_form_mut(id).unwrap().busy.as_deref(), Some("Starting GitVolt's agent…"));
            v.remote_progress(id, 3, &BootStep::Connecting, cx);
            assert_eq!(v.remote_form_mut(id).unwrap().busy.as_deref(), Some("Starting GitVolt's agent…"));
            v.remote_form_mut(id).unwrap().busy = None;
            v.connect_remote(id, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let (tabs, active, remote, profile) = window
        .read_with(&cx, |v, _| {
            let t = &v.tabs[v.active];
            (v.tabs.len(), t.id, t.remote.as_ref().map(|r| r.to_string()), v.profile.clone())
        })
        .unwrap();
    assert_eq!((tabs, active, remote.as_deref()), (2, REMOTE_REPOS, Some("devbox")), "the Open tab became it");
    assert_eq!(machine.starts(), 1);
    assert_eq!(machine.starts.lock().unwrap()[0].options, BootOptions { folder: AgentFolder::Tmp, keep: false });
    let saved = &profile["remoteConnections"][0];
    assert_eq!(
        (saved["target"].as_str(), saved["path"].as_str(), saved["keep"].as_bool()),
        (Some("devbox"), Some("/srv/shop"), Some(false))
    );

    // Another repository on the same machine: the same connection.
    let other = window.update(&mut cx, |v, _, cx| v.open_blank_tab(cx)).unwrap();
    type_in(&window, &mut cx, other, |f| &f.host, "devbox");
    type_in(&window, &mut cx, other, |f| &f.path, "/srv/docs");
    window.update(&mut cx, |v, _, cx| v.connect_remote(other, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(machine.starts(), 1, "one agent for the machine's tabs");
    assert_eq!(window.read_with(&cx, |v, _| v.tabs.iter().filter(|t| t.remote.is_some()).count()).unwrap(), 2);
}

/// Save and close group closes a remote repository's tab too, keeping how its machine is reached; reopened, it connects
/// there again, in its place in the group.
#[gpui::test]
fn a_saved_group_connects_to_its_remote_repositories_again(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |v, _, cx| {
            let at = v.active;
            v.tabs[at].alias = Some("Shop".into());
            let state = v.tabs[at].state_id.clone();
            v.profile["tabGroups"] =
                json!([{ "id": "g", "name": "Work", "color": "cyan", "collapsed": false, "tabs": [state] }]);
            v.save_and_close_group_now("g", cx);
            assert!(v.tabs.iter().all(|t| t.conn.is_none()), "closed");
            assert!(v.api.keys().is_empty(), "and its connection with it");
            // Forgotten on the Open screen meanwhile: the group has its own.
            v.profile["remoteConnections"] = json!([]);
            let saved = v.profile["savedGroups"][0]["tabs"][0].clone();
            assert_eq!((&saved["remote"]["target"], &saved["remote"]["path"]), (&json!("devbox"), &json!("/srv/shop")));
            v.reopen_saved_group("g", cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |v, _| {
            let t = v.tabs.iter().find(|t| t.conn.is_some()).expect("connected again");
            assert_eq!(
                (t.name.as_ref(), t.worktree.as_str(), t.remote.as_deref()),
                ("Shop", "/srv/shop", Some("devbox"))
            );
            assert_eq!(v.groups()[0]["tabs"], json!([t.state_id]));
            assert_eq!(v.tabs[v.active].id, t.id);
        })
        .unwrap();
    assert_eq!(machine.starts(), 2);
}

/// The path is a Linux one: absolute, or in the remote user's home. A Windows path says Windows isn't supported yet.
#[test]
fn the_path_is_absolute_or_in_the_home_folder() {
    for ok in ["", "/srv/shop", "~", "~/", " ~/repos/shop "] {
        assert_eq!(path_problem(ok, false), None, "{ok:?}");
    }
    for windows in ["C:\\Users\\ada\\shop", "c:/repos/shop", "D:", "\\\\server\\share"] {
        assert_eq!(
            path_problem(windows, false),
            Some("Windows machines aren't supported as remotes yet: the remote must be Linux"),
            "{windows:?}"
        );
    }
    for relative in ["repos/shop", "~bob/shop", "C:shop"] {
        assert_eq!(
            path_problem(relative, false),
            Some("The path on the remote must be absolute (/… or ~/…)"),
            "{relative:?}"
        );
    }
    assert_eq!(in_home("~", "/home/ada"), "/home/ada");
    assert_eq!(in_home("~/repos/shop/", "/home/ada"), "/home/ada/repos/shop");
    assert_eq!(in_home("~/shop", "/"), "/shop");
}

/// Once the agent this app sends has a Windows build, a Windows machine's paths too, whatever this machine is: the home
/// folder's in its own way of writing them. A container is still Linux.
#[test]
fn a_windows_machines_paths_are_taken_once_its_agent_is_there() {
    let taken = [
        "C:\\Users\\ada\\shop",
        "c:/repos/shop",
        "C:\\",
        "\\\\server\\share\\shop",
        "~\\repos\\shop",
        "~/shop",
        "/srv/shop",
    ];
    for ok in taken {
        assert_eq!(path_problem(ok, true), None, "{ok:?}");
    }
    for relative in ["repos\\shop", "~bob\\shop", "C:shop", "D:"] {
        let said = path_problem(relative, true);
        assert_eq!(said, Some("The path on the remote must be absolute (/…, ~/… or C:\\…)"), "{relative:?}");
    }
    // The agent's folder, named: no home folder's, and `..` would hide its parent.
    assert_eq!(agent_folder(" C:\\tools\\agents\\ ", true).as_deref(), Some("C:\\tools\\agents"));
    assert_eq!(agent_folder("/srv/agents/", true).as_deref(), Some("/srv/agents"));
    for bad in ["C:\\", "C:agents", "\\\\server\\agents", "~\\agents", "C:\\a\\..\\agents", "agents", "/", ""] {
        assert_eq!(agent_folder(bad, true), None, "{bad:?}");
    }
    assert_eq!(agent_folder("C:\\tools\\agents", false), None);

    assert_eq!(in_home("~/repos/shop", "C:\\Users\\ada"), "C:\\Users\\ada\\repos\\shop");
    assert_eq!(in_home("~\\shop\\", "C:\\Users\\ada"), "C:\\Users\\ada\\shop");
    assert_eq!(in_home("~", "C:\\Users\\ada"), "C:\\Users\\ada");

    let on = |transport| Fields { windows: true, ..fields(transport, "devbox", "C:\\repos\\shop") };
    assert!(on(RemoteTransport::Ssh).ready());
    assert_eq!(on(RemoteTransport::Docker).problem().as_deref(), Some(WINDOWS_HOST));

    // Its tab is named by the worktree's folder, and its drives are only a way to its folders.
    let label = crate::app::worktree_label("shop", "C:\\repos\\shop-fix", "C:\\repos\\shop");
    assert_eq!(label.as_deref(), Some("shop-fix"));
    let listed = |path: &str| json!({"name": "x", "path": path, "repo": false});
    assert!(listing_of(&json!({"path": "/", "folders": [listed("C:\\")]})).drives());
    assert!(!listing_of(&json!({"path": "/", "folders": [listed("/srv")]})).drives());
}

/// `~/…` is the remote user's home, as its agent says it: the repository opens and is remembered by its absolute path,
/// the same one as when that's typed.
#[gpui::test]
fn a_path_in_the_home_folder_is_the_remote_users(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    let mut opened = Vec::new();
    for (id, path) in [(Some(id), "~/shop"), (None, "/home/ada/shop")] {
        let id = id.unwrap_or_else(|| window.update(&mut cx, |v, _, cx| v.open_blank_tab(cx)).unwrap());
        type_in(&window, &mut cx, id, |f| &f.host, "devbox");
        type_in(&window, &mut cx, id, |f| &f.path, path);
        window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
        cx.run_until_parked();
        let tab = |v: &GitVolt| (v.tabs[v.active].repo_path.clone(), v.tabs[v.active].settings_key());
        opened.push(window.read_with(&cx, |v, _| tab(v)).unwrap());
    }
    assert_eq!(opened[0].0, "/home/ada/shop");
    assert_eq!(opened[0], opened[1], "one repository");
    let profile = window.read_with(&cx, |v, _| v.profile.clone()).unwrap();
    let saved = profile["remoteConnections"].as_array().unwrap();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(saved[0]["path"], "/home/ada/shop");
}

/// Browse… starts at `~/…` too, and doesn't connect for a path that can't be there.
#[gpui::test]
fn the_folder_browser_starts_in_the_home_folder(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "C:\\repos");
    window.update(&mut cx, |v, _, cx| v.browse_remote(id, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(machine.starts(), 0);
    type_in(&window, &mut cx, id, |f| &f.path, "~/shop");
    window.update(&mut cx, |v, _, cx| v.browse_remote(id, cx)).unwrap();
    cx.run_until_parked();
    let listing = form(&window, &mut cx, id, |f| f.browser.clone()).expect("the browser").listing.unwrap();
    assert_eq!(listing.path, "/home/ada/shop");
}

/// A failed start says what happened in the form, and the Open tab stays.
#[gpui::test]
fn a_failed_start_says_why_in_the_form(cx: &mut TestAppContext) {
    let machine = Machine::default();
    *machine.fail.lock().unwrap() = Some(BootError::NoShell { message: "exec: sh: not found".into() });
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    window.update(&mut cx, |v, _, cx| v.set_remote_transport(id, RemoteTransport::Docker, cx)).unwrap();
    type_in(&window, &mut cx, id, |f| &f.container, "distroless-1");
    type_in(&window, &mut cx, id, |f| &f.path, "/app");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    let (error, busy) = form(&window, &mut cx, id, |f| (f.error.clone(), f.busy.clone()));
    assert_eq!(
        error.as_deref(),
        Some("This container has no shell (sh), which GitVolt's agent needs. Use a container whose image has a shell.")
    );
    assert_eq!(busy, None);
    assert!(window.read_with(&cx, |v, _| v.api.keys().is_empty()).unwrap(), "nothing left connected");
}

/// A temp folder that can't run programs asks, in place, which folder to use instead; the answer starts it again there.
#[gpui::test]
fn a_noexec_temp_folder_asks_for_another_and_connects_there(cx: &mut TestAppContext) {
    let machine = Machine { noexec: true, ..Default::default() };
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(form(&window, &mut cx, id, |f| f.no_exec.clone()).as_deref(), Some("/tmp/gitvolt-1000"));
    assert!(cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("remote-use-cache")).is_some(), "the question shows");

    // A folder named that isn't absolute is refused before anything starts.
    type_in(&window, &mut cx, id, |f| &f.named, "agents");
    window.update(&mut cx, |v, _, cx| v.use_named_folder(id, cx)).unwrap();
    assert_eq!(machine.starts(), 1);
    assert!(form(&window, &mut cx, id, |f| f.error.clone()).is_some());

    window.update(&mut cx, |v, _, cx| v.use_cache_folder(id, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(machine.starts.lock().unwrap()[1].options.folder, AgentFolder::Cache);
    let (active, profile) = window.read_with(&cx, |v, _| (v.tabs[v.active].id, v.profile.clone())).unwrap();
    assert_eq!(active, REMOTE_REPOS);
    assert_eq!(profile["remoteConnections"][0]["folder"], "cache", "remembered for the machine");
}

/// A folder named on a Windows machine is taken once the app's agent runs there, and never for a container.
#[gpui::test]
fn a_windows_folder_is_taken_for_the_agent(cx: &mut TestAppContext) {
    let machine = Machine { noexec: true, ..Default::default() };
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    let name = |cx: &mut VisualTestContext| {
        type_in(&window, cx, id, |f| &f.named, "C:\\tools\\agents\\");
        window.update(cx, |v, _, cx| v.use_named_folder(id, cx)).unwrap();
        cx.run_until_parked();
    };
    window.update(&mut cx, |v, _, _| assert!(!v.api.windows_remotes())).unwrap();
    name(&mut cx);
    assert_eq!(machine.starts(), 0);

    // A Windows program's header is what makes it a Windows agent.
    let dir = super::live::Scratch::new("windows-agent");
    let agent = dir.path().join("gitvolt-agent.exe");
    let mut pe = vec![0u8; 256];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 128;
    pe[128..134].copy_from_slice(b"PE\0\0\x64\x86");
    std::fs::write(&agent, pe).unwrap();
    let source = gitvolt_remote::bootstrap::LocalAgent::open(&agent).unwrap();
    window.update(&mut cx, |v, _, _| v.api.set_agent_source(Arc::new(source))).unwrap();
    name(&mut cx);
    let folder = machine.starts.lock().unwrap()[0].options.folder.clone();
    assert_eq!(folder, AgentFolder::Named("C:\\tools\\agents".into()));
}

/// Browse…: connects, lists the home folder (a repository marked), goes into a folder, and "Use this folder" fills the
/// path; Connect then uses the connection the browser opened.
#[gpui::test]
fn the_folder_browser_lists_the_remote_and_fills_the_path(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    window.update(&mut cx, |v, _, cx| v.browse_remote(id, cx)).unwrap();
    cx.run_until_parked();
    let listing = form(&window, &mut cx, id, |f| f.browser.clone()).expect("the browser").listing.unwrap();
    assert_eq!(listing.path, "/home/ada");
    assert_eq!(
        listing.folders.iter().map(|f| (f.name.as_str(), f.repo)).collect::<Vec<_>>(),
        [("notes", false), ("shop", true)]
    );
    window.update(&mut cx, |v, _, cx| v.remote_list(id, "/home/ada/shop".into(), cx)).unwrap();
    cx.run_until_parked();
    window.update(&mut cx, |v, _, cx| v.pick_remote_folder(id, cx)).unwrap();
    let (path, browser) = form(&window, &mut cx, id, |f| (f.path.clone(), f.browser.clone()));
    assert_eq!(path.read_with(&cx, |i, _| i.text().to_string()), "/home/ada/shop");
    assert!(browser.is_none());
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(machine.starts(), 1, "the browser's connection");
    assert_eq!(window.read_with(&cx, |v, _| v.tabs[v.active].id).unwrap(), REMOTE_REPOS);
}

/// The pipe drops: the connection starts the agent again by itself and the tab stays, the same tab on the same
/// repository; when the tries fail it's lost, says why, and Reconnect tries again. Close connection closes its tabs and
/// ends it; Forget drops its saved settings.
#[gpui::test]
fn a_dropped_connection_reconnects_keeping_its_tab_then_closes(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    let state_id = window.read_with(&cx, |v, _| v.tabs[v.active].state_id.clone()).unwrap();

    machine.drop_now.notify_waiters();
    for _ in 0..500 {
        if machine.starts() == 2 {
            break;
        }
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
    }
    assert_eq!(machine.starts(), 2, "started again");
    wait_for(&window, &mut cx, &rt, "ssh://devbox", |s| *s == ConnState::Connected);
    let (tab_id, same) =
        window.read_with(&cx, |v, _| (v.tabs[v.active].id, v.tabs[v.active].state_id.clone())).unwrap();
    assert_eq!((tab_id, same), (REMOTE_REPOS, state_id), "the same tab");

    // The machine goes away: the tries fail, then it's lost and says why.
    *machine.fail.lock().unwrap() =
        Some(BootError::Ssh { message: "ssh: connect to host devbox port 22: No route to host".into() });
    machine.drop_now.notify_waiters();
    wait_for(&window, &mut cx, &rt, "ssh://devbox", |s| matches!(s, ConnState::Lost { .. }));
    let banner = window
        .update(&mut cx, |v, _, cx| {
            let t = v.tabs.iter().find(|t| t.id == REMOTE_REPOS).unwrap();
            v.connection_banner(t, cx)
        })
        .unwrap()
        .expect("the banner");
    assert_eq!(
        banner.text.as_ref(),
        "Lost the connection to devbox: ssh: connect to host devbox port 22: No route to host"
    );
    assert_eq!(
        banner.actions.iter().map(|a| a.label.to_string()).collect::<Vec<_>>(),
        ["Reconnect", "Close connection"]
    );

    // Reconnect, once the machine is back.
    *machine.fail.lock().unwrap() = None;
    window.update(&mut cx, |v, _, cx| v.reconnect_remote("ssh://devbox", cx)).unwrap();
    wait_for(&window, &mut cx, &rt, "ssh://devbox", |s| *s == ConnState::Connected);
    assert_eq!(
        *machine.asked.lock().unwrap(),
        [true, false, false, false, false, true],
        "only the user's starts may ask"
    );

    // Close connection: its tabs close and the connection ends.
    window.update(&mut cx, |v, _, cx| v.close_connection("ssh://devbox".into(), cx)).unwrap();
    cx.run_until_parked();
    let (remote_tabs, keys) =
        window.read_with(&cx, |v, _| (v.tabs.iter().filter(|t| t.remote.is_some()).count(), v.api.keys())).unwrap();
    assert_eq!((remote_tabs, keys.len()), (0, 0));

    // Forget: the saved connection goes.
    let saved = window.read_with(&cx, |v, _| v.profile["remoteConnections"][0].clone()).unwrap();
    window.update(&mut cx, |v, _, cx| v.forget_remote_connection(saved, cx)).unwrap();
    assert_eq!(window.read_with(&cx, |v, _| v.profile["remoteConnections"].clone()).unwrap(), json!([]));
}

/// A machine that wants a password: a reconnect by itself would have to ask, so it stops at once and waits for
/// Reconnect, which may ask.
#[gpui::test]
fn a_reconnect_that_needs_a_password_waits_for_reconnect(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    *machine.password.lock().unwrap() = true;
    machine.drop_now.notify_waiters();
    wait_for(&window, &mut cx, &rt, "ssh://devbox", |s| matches!(s, ConnState::Lost { .. }));
    assert_eq!(machine.starts(), 2, "one try by itself, not the rest");
    let state = window.read_with(&cx, |v, _| v.api.state("ssh://devbox")).unwrap();
    assert_eq!(state, Some(ConnState::Lost { why: crate::backend::NEEDS_CREDENTIAL.into() }));
    window.update(&mut cx, |v, _, cx| v.reconnect_remote("ssh://devbox", cx)).unwrap();
    wait_for(&window, &mut cx, &rt, "ssh://devbox", |s| *s == ConnState::Connected);
    assert_eq!(*machine.asked.lock().unwrap(), [true, false, true]);
}

/// A worktree's or a submodule's tab from a remote tab opens on that machine, through its connection, not on this
/// one's disk at the same path; and a local tab at that path isn't taken for it.
#[gpui::test]
fn a_worktree_or_submodule_of_a_remote_tab_opens_on_its_machine(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    let remote = window.read_with(&cx, |v, _| v.tabs[v.active].id).unwrap();
    window
        .update(&mut cx, |v, _, cx| {
            // A tab here showing the same path: not the remote worktree's.
            let mut here = crate::app::Tab::new(7, "shop-feature".into(), cx);
            here.worktree = "/srv/shop-feature".into();
            v.tabs.push(here);
            v.open_worktree_tab(remote, "/srv/shop-feature".into(), cx);
        })
        .unwrap();
    for _ in 0..50 {
        cx.run_until_parked();
        if window
            .read_with(&cx, |v, _| v.tabs.iter().any(|t| t.conn.is_some() && t.worktree == "/srv/shop-feature"))
            .unwrap()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let opened = window
        .read_with(&cx, |v, _| {
            let t = &v.tabs[v.active];
            (
                t.worktree.clone(),
                t.conn.as_ref().map(|c| c.to_string()),
                v.api.remote_label(crate::app::core_repo(t.id)),
            )
        })
        .unwrap();
    assert_eq!(opened, ("/srv/shop-feature".into(), Some("ssh://devbox".into()), Some("devbox".into())));
    assert_eq!(machine.starts(), 1, "through the connection open");

    window
        .update(&mut cx, |v, _, cx| {
            v.active = v.tabs.iter().position(|t| t.id == remote).unwrap();
            v.open_submodule("/srv/shop".into(), "vendor/lib".into(), cx);
        })
        .unwrap();
    for _ in 0..50 {
        cx.run_until_parked();
        if window.read_with(&cx, |v, _| v.tabs[v.active].worktree == "/srv/shop/vendor/lib").unwrap() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let sub = window.read_with(&cx, |v, _| (v.tabs[v.active].worktree.clone(), v.tabs[v.active].conn.clone())).unwrap();
    assert_eq!((sub.0.as_str(), sub.1.as_deref()), ("/srv/shop/vendor/lib", Some("ssh://devbox")));
}

/// A remote repository's forge project, not agreed to: the section asks, in place; the answer (or the palette's
/// command) is kept for that machine in the profile, once.
#[gpui::test]
fn the_forge_question_is_answered_for_the_machine(cx: &mut TestAppContext) {
    use gitvolt_core::forge::ForgeKind;
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    type_in(&window, &mut cx, id, |f| &f.host, "devbox");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    let ask = crate::forge::store::ForgeAsk {
        kind: ForgeKind::GitLab,
        host: "GitLab.example.test".into(),
        path: "group/private".into(),
    };
    assert_eq!(
        crate::forge::section::ask_text(ask.kind, &ask.path, "devbox"),
        "Use your GitLab account for group/private on devbox?"
    );
    assert!(crate::commands::get("forge.useAccountRemote").is_some(), "in the registry");
    let invoke = |cx: &mut VisualTestContext| {
        window.update(cx, |v, window, cx| crate::commands::invoke("forge.useAccountRemote", v, window, cx)).unwrap()
    };
    assert!(!invoke(&mut cx), "nothing to ask yet");
    window
        .update(&mut cx, |v, _, cx| {
            let t = &mut v.tabs[v.active];
            t.forge.kind = Some(ask.kind);
            t.forge.confirm = Some(ask.clone());
            t.sync_mr_section(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(invoke(&mut cx), "Ctrl+P's command answers it");
    // Asked again (a second machine's tab, say): kept once.
    window
        .update(&mut cx, |v, _, cx| {
            let tab = v.tabs[v.active].id;
            v.tabs[v.active].forge.confirm = Some(ask.clone());
            v.forge_agree(tab, cx);
        })
        .unwrap();
    let (profile, confirm) = window
        .read_with(&cx, |v, _| (v.profile["remoteForgeProjects"].clone(), v.tabs[v.active].forge.confirm.clone()))
        .unwrap();
    assert_eq!(profile, json!({"ssh://devbox": ["gitlab.example.test/group/private"]}), "once, for that machine");
    assert_eq!(confirm, None);
}

/// "Open remote repository…" is a command (Ctrl+P, the File menu): a new Open tab with the keyboard in the SSH host.
#[gpui::test]
fn the_command_opens_the_form_with_the_keyboard_in_it(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, _) = open_tab(cx, &machine);
    let command = crate::commands::get("file.openRemote").expect("in the registry");
    assert_eq!(window.read_with(&cx, |v, _| command.label_for(v)).unwrap(), "Open remote repository…");
    let before = window.read_with(&cx, |v, _| v.tabs.len()).unwrap();
    window.update(&mut cx, |v, window, cx| assert!(crate::commands::invoke("file.openRemote", v, window, cx))).unwrap();
    cx.run_until_parked();
    let (tabs, open, focus) = window
        .update(&mut cx, |v, window, cx| {
            let t = &v.tabs[v.active];
            let host = t.open_screen.as_ref().map(|s| s.remote.host.clone()).unwrap();
            (v.tabs.len(), t.is_open_tab(), host.read(cx).is_focused(window))
        })
        .unwrap();
    assert_eq!((tabs, open, focus), (before + 1, true, true));
}

/// Each section is drawn in its box, the boxes in the window, at the widths a window takes at 100 % and 125 % (1024,
/// 1280, 1600 and 2000 px): three columns from 1200, else Recent over Your repos beside the rest. The Remote box with
/// everything in it: suggestions, its agent's options unfolded, two recent connections.
#[gpui::test]
fn each_section_is_drawn_inside_its_box_at_every_width(cx: &mut TestAppContext) {
    use crate::open::view::{Columns, columns_at};
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    let mut profile = json!({ "id": "p", "recent": [
        { "path": "/home/ada/repos/harbor", "name": "harbor", "openedAt": 2 },
        { "path": "/home/ada/repos/a-repository-with-a-rather-long-name", "name": "a-repository-with-a-rather-long-name", "openedAt": 1 },
    ], "reposFolder": "/home/ada/repos", "reposFolders": ["/home/ada/repos"] });
    remember_connection(&mut profile, fields(RemoteTransport::Ssh, "devbox", "/srv/shop").saved("/srv/shop", 1));
    remember_connection(
        &mut profile,
        fields(RemoteTransport::Docker, "dev-env", "/work/harbor").saved("/work/harbor", 2),
    );
    window
        .update(&mut cx, |v, _, cx| {
            v.profile = profile;
            let f = v.remote_form_mut(id).unwrap();
            f.hosts = ssh_config_hosts(SSH_CONFIG);
            f.agent_open = true;
            cx.notify();
        })
        .unwrap();
    type_in(&window, &mut cx, id, |f| &f.path, "/home/ada/repos/harbor");
    let boxes: [(&str, &[&str]); 5] = [
        ("open-box-recent", &["open-recent:harbor", "open-recent:a-repository-with-a-rather-long-name"]),
        ("open-box-open", &["open-directory"]),
        ("open-box-clone", &["open-url", "open-dest", "open-clone"]),
        (
            "open-box-remote",
            &[
                "remote-host",
                "remote-path",
                "remote-browse",
                "remote-agent-options",
                "remote-folders",
                "remote-keep",
                "remote-connect",
                "remote-saved:0",
                "remote-saved:1",
            ],
        ),
        ("open-box-yours", &["open-add-folder"]),
    ];
    for width in [1024. / 1.25, 1024., 1280. / 1.25, 1280., 1600. / 1.25, 1600., 2000. / 1.25, 2000.] {
        cx.simulate_resize(size(px(width), px(800.)));
        cx.run_until_parked();
        let at = |cx: &mut VisualTestContext, key: &str| {
            cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("{key} at {width}"))
        };
        for (b, inside) in boxes {
            let outer = at(&mut cx, b);
            assert!(outer.left() >= px(0.) && outer.right() <= px(width), "{b} is in the window at {width}: {outer:?}");
            for key in inside {
                let r = at(&mut cx, key);
                assert!(
                    r.left() >= outer.left() + px(1.)
                        && r.right() <= outer.right() - px(1.)
                        && r.top() >= outer.top()
                        && r.bottom() <= outer.bottom(),
                    "{key} is inside {b} at {width}: {r:?} in {outer:?}"
                );
            }
        }
        let (recent, open, yours) =
            (at(&mut cx, "open-box-recent"), at(&mut cx, "open-box-open"), at(&mut cx, "open-box-yours"));
        match columns_at(width) {
            Columns::Three => {
                assert!(recent.right() < open.left() && open.right() < yours.left(), "three columns at {width}");
            }
            Columns::Two => {
                assert!(
                    recent.left() == yours.left() && recent.bottom() < yours.top(),
                    "Recent over Your repos at {width}"
                );
                assert!(recent.right() < open.left(), "beside the rest at {width}");
            }
        }
    }
    assert_eq!(columns_at(1199.), Columns::Two);
    assert_eq!(columns_at(1200.), Columns::Three);
}

/// The agent's options start folded, saying what they're set to; Enter on the line unfolds them below it, where only
/// the box grows.
#[gpui::test]
fn the_agent_options_fold_under_their_line(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    let drawn = |cx: &mut VisualTestContext, key: &str| cx.update(|_, cx| crate::ui::Ui::get(cx).drawn(key));
    assert!(drawn(&mut cx, "remote-agent-options") && !drawn(&mut cx, "remote-keep"));
    let line = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("remote-agent-options")).unwrap();
    let focus = form(&window, &mut cx, id, |f| f.focus["remote:agent-options"].clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(form(&window, &mut cx, id, |f| f.agent_open));
    assert!(drawn(&mut cx, "remote-keep") && drawn(&mut cx, "remote-folders"));
    let after = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("remote-agent-options")).unwrap();
    assert_eq!(line, after, "the line stays put");
    let keep = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("remote-keep")).unwrap();
    assert!(keep.top() > after.bottom());
}

/// A folder of a test's own, removed after it.
pub(crate) struct Scratch(std::path::PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Scratch {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gitvolt-optin-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// GitVolt's GitHub release, faked: the agents' bytes by URL, or every download failing with `fail`.
#[derive(Default)]
pub(crate) struct Release {
    files: HashMap<String, Vec<u8>>,
    fail: Option<gitvolt_core::error::GbErrorKind>,
    asked: Mutex<Vec<String>>,
}

impl gitvolt_core::updates::UpdateSource for Release {
    fn releases(&self) -> gitvolt_core::forge::ForgeFuture<'_, Vec<gitvolt_core::updates::release::GhRelease>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn fetch<'a>(&'a self, _: &'a str) -> gitvolt_core::forge::ForgeFuture<'a, Vec<u8>> {
        Box::pin(async { Err(GbError::other("not in this fake")) })
    }
    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a std::path::Path,
        progress: gitvolt_core::updates::DownloadProgress,
        _: Arc<std::sync::atomic::AtomicBool>,
    ) -> gitvolt_core::forge::ForgeFuture<'a, u64> {
        self.asked.lock().unwrap().push(url.to_string());
        let (body, fail) = (self.files.get(url).cloned(), self.fail);
        Box::pin(async move {
            if let Some(kind) = fail {
                return Err(GbError::new(kind, "Couldn't connect to github.com"));
            }
            let body = body.ok_or_else(|| GbError::new(gitvolt_core::error::GbErrorKind::NotFound, "Not found"))?;
            std::fs::write(dest, &body).map_err(|e| GbError::other(e.to_string()))?;
            progress(body.len() as u64);
            Ok(body.len() as u64)
        })
    }
}

/// The pinned agent's version (its own release line, `agent/v0.1.0`).
const VERSION: &str = "0.1.0";

/// The agent release of [`VERSION`] with both architectures' agents, and the pins a build of it carries.
fn release(scratch: &Scratch) -> (Release, String) {
    let mut r = Release::default();
    let mut pins = String::new();
    for arch in ["x86_64", "aarch64"] {
        let name = format!("gitvolt-agent-{VERSION}-linux-{arch}.xz");
        let body = format!("a fictional agent for {arch}").into_bytes();
        let file = scratch.path().join(&name);
        std::fs::write(&file, &body).unwrap();
        pins += &format!("{}  {name}\n", gitvolt_core::updates::release::sha256_file(&file).unwrap());
        std::fs::remove_file(&file).unwrap();
        let url = format!("https://github.example/GitVoltApp/gitvolt/releases/download/agent/v{VERSION}/{name}");
        r.files.insert(url, body);
    }
    (r, pins)
}

/// A window with an Open tab and remote repositories off; its agents come from `release` with `pins`.
fn off_tab(
    cx: &mut TestAppContext,
    release: Release,
    pins: Option<&str>,
    cache: &std::path::Path,
) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime, u32, Arc<AgentDownloads>) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    let pins = pins.map(|p| AgentPins::from_sums(VERSION, p));
    let downloads =
        Arc::new(AgentDownloads::new(Arc::new(release), "https://github.example", pins, cache.to_path_buf()));
    let d = downloads.clone();
    let id = window
        .update(&mut cx, |v, _, cx| {
            v.profile = json!({ "id": "p", "recent": [] });
            v.settings = json!({ "remoteRepositories": false });
            v.api.set_agents(crate::backend::Agents { downloads: d, local: None });
            v.api.set_connector_factory(Machine::default().factory());
            v.sync_remote_enabled();
            v.open_blank_tab(cx)
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx, rt, id, downloads)
}

/// Drawn in the last frame.
fn drawn(cx: &mut VisualTestContext, key: &str) -> bool {
    cx.update(|_, cx| crate::ui::Ui::get(cx).drawn(key))
}

#[test]
fn the_download_says_how_far_it_is_and_why_it_failed() {
    use gitvolt_core::error::GbErrorKind;
    assert_eq!(optin::fetch_text(AgentTarget::LinuxX86_64, 0), "Downloading the x86_64 agent…");
    assert_eq!(optin::fetch_text(AgentTarget::LinuxAarch64, 2_000_000), "Downloading the ARM64 agent (1.9 MB)…");
    let offline = GbError::new(GbErrorKind::Network, "Couldn't download GitVolt's remote agent: no route to host.");
    assert_eq!(
        optin::fetch_error_text(&offline),
        "Couldn't download GitVolt's remote agent: no route to host. Check that this computer is online, and the proxy \
         and certificates in Settings › Network."
    );
}

/// Off by default: the Remote box says what remote repositories are and offers Download and enable, with no form; a
/// saved connection doesn't connect.
#[gpui::test]
fn off_the_box_explains_the_feature_and_has_no_form(cx: &mut TestAppContext) {
    let scratch = Scratch::new("off");
    let (window, mut cx, _rt, id, downloads) = off_tab(cx, Release::default(), None, scratch.path());
    assert!(drawn(&mut cx, "remote-enable"));
    for key in ["remote-host", "remote-path", "remote-connect", "remote-agent-options"] {
        assert!(!drawn(&mut cx, key), "{key} isn't drawn while it's off");
    }
    assert!(!downloads.enabled());
    let saved = fields(RemoteTransport::Ssh, "devbox", "/srv/shop").saved("/srv/shop", 1);
    window.update(&mut cx, |v, _, cx| v.open_saved_connection(id, saved, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(window.read_with(&cx, |v, _| v.api.keys().len()).unwrap(), 0, "nothing connected");
}

/// Download and enable: its progress takes the button's row, both agents are downloaded and checked, then the setting
/// is on and the form shows.
#[gpui::test]
fn download_and_enable_downloads_both_agents_then_shows_the_form(cx: &mut TestAppContext) {
    let scratch = Scratch::new("enable");
    let (release, pins) = release(&scratch);
    let cache = scratch.path().join("remote-agent");
    let (window, mut cx, _rt, _id, downloads) = off_tab(cx, release, Some(&pins), &cache);
    window.update(&mut cx, |v, _, cx| v.enable_remote(cx)).unwrap();
    let busy = window.read_with(&cx, |v, _| v.remote_optin.busy.clone()).unwrap();
    assert_eq!(busy.as_deref(), Some("Downloading the x86_64 agent…"));
    cx.run_until_parked();
    let (on, busy, error) = window
        .read_with(&cx, |v, _| (v.remote_enabled(), v.remote_optin.busy.clone(), v.remote_optin.error.clone()))
        .unwrap();
    assert_eq!((on, busy, error), (true, None, None));
    assert!(downloads.enabled(), "connections may download now");
    assert_eq!(downloads.downloaded().len(), 2, "x86_64's and ARM64's");
    assert!(drawn(&mut cx, "remote-host") && drawn(&mut cx, "remote-connect"));
    assert!(!drawn(&mut cx, "remote-enable"));
}

/// A failed download says why, in the box, and remote repositories stay off.
#[gpui::test]
fn a_failed_download_says_why_and_leaves_it_off(cx: &mut TestAppContext) {
    let scratch = Scratch::new("failed");
    let (mut release, pins) = release(&scratch);
    release.fail = Some(gitvolt_core::error::GbErrorKind::Network);
    let (window, mut cx, _rt, _id, downloads) = off_tab(cx, release, Some(&pins), &scratch.path().join("cache"));
    window.update(&mut cx, |v, _, cx| v.enable_remote(cx)).unwrap();
    cx.run_until_parked();
    let (on, error) = window.read_with(&cx, |v, _| (v.remote_enabled(), v.remote_optin.error.clone())).unwrap();
    let error = error.expect("a failure");
    assert!(!on && !downloads.enabled());
    assert!(error.starts_with("Couldn't download GitVolt's remote agent: Couldn't connect to github.com"), "{error}");
    assert!(error.ends_with("Settings › Network."), "{error}");
    assert!(drawn(&mut cx, "remote-enable") && !drawn(&mut cx, "remote-host"));
}

#[gpui::test]
fn a_build_from_source_says_it_has_no_agents_to_download(cx: &mut TestAppContext) {
    let scratch = Scratch::new("source");
    let (window, mut cx, _rt, _id, _) = off_tab(cx, Release::default(), None, scratch.path());
    window.update(&mut cx, |v, _, cx| v.enable_remote(cx)).unwrap();
    cx.run_until_parked();
    let error = window.read_with(&cx, |v, _| v.remote_optin.error.clone()).unwrap();
    assert_eq!(error.as_deref(), Some(optin::FROM_SOURCE));
}

/// "Open remote repository…" opens the Remote box either way: off, with the keyboard on Download and enable.
#[gpui::test]
fn the_command_opens_the_remote_box_while_it_is_off(cx: &mut TestAppContext) {
    let scratch = Scratch::new("command");
    let (window, mut cx, _rt, _, _) = off_tab(cx, Release::default(), None, scratch.path());
    window.update(&mut cx, |v, window, cx| assert!(crate::commands::invoke("file.openRemote", v, window, cx))).unwrap();
    cx.run_until_parked();
    let focused = window
        .update(&mut cx, |v, window, _| {
            let s = v.tabs[v.active].open_screen.as_ref().unwrap();
            s.remote.focus["remote:enable"].is_focused(window)
        })
        .unwrap();
    assert!(focused, "the keyboard is on Download and enable");
    assert!(drawn(&mut cx, "remote-enable"));
}

/// The web UI's Remote box (the site's demo) explains the feature with the same words, shortened.
#[test]
fn the_web_uis_remote_box_says_the_same() {
    let web = include_str!("../../../../../ui/src/open/OpenRepoScreen.tsx");
    for line in [optin::WHAT, optin::WHAT_WINDOWS, optin::HOW[0], optin::HOW_WINDOWS, optin::HOW[1], optin::HOW[2]] {
        assert!(web.contains(line), "the web UI lacks: {line}");
    }
    let marks = include_str!("../../../../../ui/src/open/remoteExperimental.ts");
    for line in [optin::EXPERIMENTAL_NOTE, "Remote · Experimental", "(experimental)"] {
        assert!(marks.contains(line), "the web UI lacks: {line}");
    }
    assert_eq!(marks.contains("REMOTE_EXPERIMENTAL = true"), optin::EXPERIMENTAL, "both UIs mark it, or neither");
    // The web UI names Windows once the pinned agent has a build for it, as this one does by itself.
    let windows = gitvolt_core::updates::agent::PINS_JSON.contains("-windows-");
    assert_eq!(marks.contains("REMOTE_WINDOWS = true"), windows, "set REMOTE_WINDOWS in remoteExperimental.ts");
}

/// Experimental for now: the caption, the explanation's first line and the command's tooltip say so (Settings' summary:
/// settings/remote.rs).
#[gpui::test]
fn remote_repositories_are_marked_experimental(cx: &mut TestAppContext) {
    assert_eq!(optin::CAPTION, "Remote · Experimental");
    assert!(optin::EXPERIMENTAL_NOTE.starts_with("Experimental: "));
    let command = crate::commands::get("file.openRemote").expect("the command");
    assert!(command.full_tooltip().contains("Docker or Podman container (experimental)"), "{}", command.full_tooltip());

    let scratch = Scratch::new("experimental");
    let (_window, mut cx, _rt, _, _) = off_tab(cx, Release::default(), None, scratch.path());
    assert!(drawn(&mut cx, "remote-enable"), "the explanation, under its caption, is drawn");
}

/// The caption's (?) is there off and on: the keyboard reaches it, and focused it shows the explanation; Esc hides it.
#[gpui::test]
fn the_help_icon_shows_the_explanation_on_focus(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt, id) = open_tab(cx, &machine);
    assert!(drawn(&mut cx, "remote-help"), "on: the (?) is drawn");
    let shown = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::ui::tooltip::shown_from_code(cx));
    assert_eq!(shown(&mut cx), None);
    window
        .update(&mut cx, |v, window, cx| {
            let f = v.remote_form_mut(id).unwrap();
            let h = f.stop("help", cx);
            assert!(h.tab_stop, "Tab reaches it");
            h.focus(window, cx);
        })
        .unwrap();
    cx.simulate_keystrokes("shift");
    cx.run_until_parked();
    assert_eq!(shown(&mut cx).as_deref(), Some("remote-help"), "focused from the keyboard: the card shows");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(shown(&mut cx), None, "Esc hides it");
}

/// Off, the (?) is there too, beside the explanation.
#[gpui::test]
fn the_help_icon_is_there_while_it_is_off(cx: &mut TestAppContext) {
    let scratch = Scratch::new("help-off");
    let (_window, mut cx, _rt, _, _) = off_tab(cx, Release::default(), None, scratch.path());
    assert!(drawn(&mut cx, "remote-help"));
}

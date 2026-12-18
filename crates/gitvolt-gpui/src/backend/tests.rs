use super::*;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use gitvolt_remote::frame::{Inbox, Kind, put_frame, read_frame};
use gitvolt_remote::{Hello, PROTOCOL, RemoteFacts};
use serde_json::json;
use std::prelude::v1::test;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};

#[cfg(unix)]
pub(crate) mod agent;

/// A binary of the workspace's, built for this test build's profile: only a package's own tests get its binaries built
/// for them (`CARGO_BIN_EXE_*`), so it's built here, once per test process (a no-op when it's up to date).
pub(crate) fn built(package: &'static str) -> std::path::PathBuf {
    static BUILT: Mutex<Vec<(&str, std::path::PathBuf)>> = Mutex::new(Vec::new());
    let mut built = BUILT.lock().unwrap();
    if let Some((_, path)) = built.iter().find(|(p, _)| *p == package) {
        return path.clone();
    }
    let exe = std::env::current_exe().expect("the test binary");
    // Under `target/<profile>/`, how deep depending on cargo's layout (`deps/`, or 1.100's
    // `build/<package>/<hash>/out/`): the profile's folder is the one with cargo's lock in it.
    let profile_dir = exe.ancestors().find(|a| a.join(".cargo-lock").exists()).expect("target/<profile>").to_path_buf();
    let target = profile_dir.parent().expect("target").to_path_buf();
    let profile = match profile_dir.file_name().and_then(|n| n.to_str()) {
        Some("debug") | None => "dev".to_string(),
        Some(p) => p.to_string(),
    };
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = std::process::Command::new(cargo)
        .args(["build", "-q", "-p", package, "--profile", &profile, "--target-dir"])
        .arg(&target)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("cargo runs");
    assert!(status.success(), "cargo build -p {package}");
    let path = profile_dir.join(format!("{package}{}", std::env::consts::EXE_SUFFIX));
    built.push((package, path.clone()));
    path
}

fn local() -> Arc<Api> {
    Arc::new(Api::new(GitCli::new(Arc::new(CommandLog::new(10))), None))
}

/// An agent of the test's own over a pipe: what the app sends it, and its answers by hand.
struct Fake {
    r: ReadHalf<DuplexStream>,
    w: WriteHalf<DuplexStream>,
    inbox: Inbox,
}

impl Fake {
    async fn connect(backends: &Backends, label: &str) -> (Arc<Connection>, Fake) {
        let (agent, app) = tokio::io::duplex(1 << 20);
        let (r, mut w) = tokio::io::split(agent);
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
        w.write_all(&wire).await.unwrap();
        let (ar, aw) = tokio::io::split(app);
        let (calls, seen) = backends.calls_for();
        let client = AgentClient::connect(ar, aw, backends.agent_settings(), calls).await.unwrap();
        let mut fake = Fake { r, w, inbox: Inbox::default() };
        assert_eq!(fake.next().await.0, Kind::Welcome);
        (backends.adopt(label, client, None, seen), fake)
    }

    /// Opens `/srv/shop` through it, the agent's id 3: the app's `REMOTE_REPOS`.
    async fn open_shop(&mut self, backends: &Arc<Backends>, conn: &Arc<Connection>) {
        let open = tokio::spawn({
            let (b, c) = (backends.clone(), conn.clone());
            async move { b.open_remote(&c, "/srv/shop".into()).await }
        });
        let (id, _) = self.request().await;
        self.send(Kind::Json, id, json!({"id": 3, "name": "shop", "path": "/srv/shop", "worktree": "/srv/shop"})).await;
        open.await.unwrap().unwrap();
    }

    /// A call of the agent's into the app (`forgeSshUrl`): its answer, or its error.
    async fn call(&mut self, id: u32, url: &str) -> (Kind, Value) {
        self.send(Kind::Call, id, json!({"call": "forgeSshUrl", "params": {"url": url}})).await;
        loop {
            let (kind, got, v) = self.next().await;
            if got == id && matches!(kind, Kind::CallJson | Kind::CallError) {
                return (kind, v);
            }
        }
    }

    async fn next(&mut self) -> (Kind, u32, Value) {
        loop {
            let frame = read_frame(&mut self.r).await.unwrap().expect("the app's next message");
            if let Some(m) = self.inbox.push(frame).unwrap() {
                return (m.kind, m.id, serde_json::from_slice(&m.payload).unwrap_or(Value::Null));
            }
        }
    }

    /// The next request: its id, and itself.
    async fn request(&mut self) -> (u32, Value) {
        let (kind, id, v) = self.next().await;
        assert_eq!(kind, Kind::Request, "{v}");
        (id, v)
    }

    async fn send(&mut self, kind: Kind, id: u32, v: Value) {
        let mut wire = Vec::new();
        put_frame(&mut wire, kind as u8, id, &serde_json::to_vec(&v).unwrap());
        self.w.write_all(&wire).await.unwrap();
    }
}

/// A repository's requests go to its backend, its id the agent's; the rest stay here. Ops and prompts come back in
/// the app's numbering, and go back in the agent's.
#[tokio::test]
async fn a_remote_repositorys_requests_go_to_its_agent_in_its_ids() {
    let backends = Arc::new(Backends::new(local()));
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    let open = tokio::spawn({
        let (b, c) = (backends.clone(), conn.clone());
        async move { b.open_remote(&c, "/srv/shop".into()).await }
    });
    let (id, req) = agent.request().await;
    assert_eq!(req, json!({"method": "openRepo", "params": {"path": "/srv/shop"}}));
    agent.send(Kind::Json, id, json!({"id": 3, "name": "shop", "path": "/srv/shop", "worktree": "/srv/shop"})).await;
    let opened = open.await.unwrap().unwrap();
    assert_eq!(opened["id"], REMOTE_REPOS, "the app's own id for it");
    assert_eq!(backends.remote_label(REMOTE_REPOS).as_deref(), Some("devbox"));
    assert!(backends.remote_label(1).is_none());

    let sidebar = tokio::spawn({
        let b = backends.clone();
        async move { b.dispatch(Request::Sidebar { repo: REMOTE_REPOS }).await }
    });
    let (id, req) = agent.request().await;
    assert_eq!(req, json!({"method": "sidebar", "params": {"repo": 3}}));
    agent.send(Kind::Json, id, json!({"branches": []})).await;
    assert_eq!(sidebar.await.unwrap().unwrap(), json!({"branches": []}));

    // A push's answer names its op: the app's, so the toast's link finds its Activity entry; cancelling it reaches the
    // agent as its own.
    let push = tokio::spawn({
        let b = backends.clone();
        async move { b.dispatch(Request::QueueState { repo: REMOTE_REPOS }).await }
    });
    let (id, _) = agent.request().await;
    agent.send(Kind::Json, id, json!({"op": 7, "running": {"id": 1, "label": "Push", "kind": "push", "op": 7}, "queued": [{"id": 2, "label": "Fetch", "kind": "fetch", "op": 8}]})).await;
    let answer = push.await.unwrap().unwrap();
    let op = answer["op"].as_u64().unwrap();
    assert_eq!((op >> OP_BITS, op & 0xff), (1, 7));
    assert_eq!(answer["running"]["op"], op);
    assert_eq!(answer["queued"][0]["op"].as_u64().unwrap() & 0xff, 8);
    let cancel = tokio::spawn({
        let b = backends.clone();
        async move { b.dispatch(Request::CancelOp { op }).await }
    });
    let (id, req) = agent.request().await;
    assert_eq!(req, json!({"method": "cancelOp", "params": {"op": 7}}));
    agent.send(Kind::Json, id, Value::Null).await;
    cancel.await.unwrap().unwrap();

    // The app's own requests, and a repository of this machine's, never reach the agent.
    assert!(backends.dispatch(Request::CommandLog).await.is_ok());
    assert!(backends.dispatch(Request::Sidebar { repo: 1 }).await.is_err(), "the core here has no repository 1");
    backends.show_worktree(REMOTE_REPOS, "/srv/shop");
    let (kind, _, control) = agent.next().await;
    assert_eq!(kind, Kind::Control);
    assert_eq!(control, json!({"control": "showWorktree", "params": {"repo": 3, "worktree": "/srv/shop"}}));
}

/// The agent's events come in the app's ids; one about a repository the app didn't open through it is dropped.
#[tokio::test]
async fn an_agents_events_come_in_the_apps_ids() {
    let backends = Arc::new(Backends::new(local()));
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    let mut events = backends.remote_events();
    let open = tokio::spawn({
        let (b, c) = (backends.clone(), conn.clone());
        async move { b.open_remote(&c, "/srv/shop".into()).await }
    });
    let (id, _) = agent.request().await;
    agent.send(Kind::Json, id, json!({"id": 3, "name": "shop", "path": "/srv/shop", "worktree": "/srv/shop"})).await;
    open.await.unwrap().unwrap();
    agent.send(Kind::Event, 0, json!({"type": "refsUpdated", "repo": 9})).await;
    agent
        .send(
            Kind::Event,
            0,
            json!({"type": "opStarted", "op": 5, "kind": "fetch", "repo": 3, "label": "shop", "interactive": true}),
        )
        .await;
    agent.send(Kind::Event, 0, json!({"type": "refsUpdated", "repo": 3})).await;
    let first = events.recv().await.unwrap();
    let AppEvent::OpStarted { op, repo, .. } = first else { panic!("{first:?}") };
    assert_eq!((op, repo), ((1 << OP_BITS) | 5, Some(REMOTE_REPOS)), "repository 9's event was dropped");
    assert_eq!(events.recv().await.unwrap(), AppEvent::RefsUpdated { repo: REMOTE_REPOS });
}

/// What a hostile agent sends about ops and prompts: a credential prompt for no op the app saw start there never shows
/// (it would look like one of the app's own); for one running, it does, and says the machine. Op and prompt ids past
/// the agent's bits (which would be another connection's) are dropped, and an op's events count only once it started.
#[tokio::test]
async fn an_agents_prompts_and_ops_are_taken_only_for_ops_it_started() {
    let backends = Arc::new(Backends::new(local()));
    let (other, _second) = Fake::connect(&backends, "build-02").await;
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    assert_eq!((other.number, conn.number), (1, 2));
    let mut events = backends.remote_events();
    agent.open_shop(&backends, &conn).await;
    let waiting = |prompt: u64, op: u64| json!({"type": "authWaiting", "prompt": prompt, "op": op, "repo": 3, "text": "Password for 'https://git.example.test': ", "secret": true, "ssh": null});
    // Unsolicited: no op started.
    agent.send(Kind::Event, 0, waiting(1, 9)).await;
    agent
        .send(Kind::Event, 0, json!({"type": "opProgress", "op": 9, "phase": "Receiving objects", "percent": 10}))
        .await;
    // Another connection's ids, forged: connection 1's op 5.
    let forged = (1u64 << OP_BITS) | 5;
    agent.send(Kind::Event, 0, json!({"type": "opStarted", "op": forged, "kind": "fetch", "repo": 3, "label": "shop", "interactive": true})).await;
    agent.send(Kind::Event, 0, waiting(forged, forged)).await;
    // Then the real thing: the user's fetch, and its prompt.
    agent
        .send(
            Kind::Event,
            0,
            json!({"type": "opStarted", "op": 7, "kind": "fetch", "repo": 3, "label": "shop", "interactive": true}),
        )
        .await;
    agent.send(Kind::Event, 0, waiting(2, 7)).await;
    let started = events.recv().await.unwrap();
    assert!(matches!(started, AppEvent::OpStarted { op, .. } if op == (2 << OP_BITS) | 7), "{started:?}");
    let AppEvent::AuthWaiting { prompt, op, .. } = events.recv().await.unwrap() else { panic!("the prompt") };
    assert_eq!((prompt, op), ((2 << OP_BITS) | 2, (2 << OP_BITS) | 7), "nothing before it came through");
    assert_eq!(backends.prompt_host(prompt).as_deref(), Some("devbox"), "the prompt says the machine");
    assert_eq!(crate::feedback::auth::asks("devbox"), "devbox asks:");
    assert_eq!(backends.prompt_host(5), None, "one of this machine's own");
    // Once the op finished, its prompts are refused again.
    agent.send(Kind::Event, 0, json!({"type": "opFinished", "op": 7, "kind": "fetch", "repo": 3, "outcome": "ok", "message": null, "command": null})).await;
    agent.send(Kind::Event, 0, waiting(3, 7)).await;
    agent.send(Kind::Event, 0, json!({"type": "refsUpdated", "repo": 3})).await;
    let finished = events.recv().await.unwrap();
    assert!(matches!(finished, AppEvent::OpFinished { .. }), "{finished:?}");
    assert_eq!(
        events.recv().await.unwrap(),
        AppEvent::RefsUpdated { repo: REMOTE_REPOS },
        "the late prompt was dropped"
    );
}

/// The agent's `forgeSshUrl` call: refused unless an op the user started there runs, one at a time, a few per op.
#[tokio::test]
async fn the_agents_ssh_url_call_is_answered_only_while_the_users_op_runs() {
    let backends = Arc::new(Backends::new(local()));
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    agent.open_shop(&backends, &conn).await;
    let mut events = backends.remote_events();
    let url = "https://git.example.test/group/private.git";
    assert_eq!(agent.call(1, url).await.0, Kind::CallError, "unsolicited");
    // A background op isn't the user's.
    agent
        .send(
            Kind::Event,
            0,
            json!({"type": "opStarted", "op": 4, "kind": "fetch", "repo": 3, "label": "shop", "interactive": false}),
        )
        .await;
    events.recv().await.unwrap();
    assert_eq!(agent.call(2, url).await.0, Kind::CallError, "a background fetch");
    agent
        .send(
            Kind::Event,
            0,
            json!({"type": "opStarted", "op": 5, "kind": "fetch", "repo": 3, "label": "shop", "interactive": true}),
        )
        .await;
    events.recv().await.unwrap();
    for id in 3..3 + SSH_URLS_PER_OP {
        let (kind, answer) = agent.call(id, url).await;
        assert_eq!((kind, answer), (Kind::CallJson, Value::Null), "no account here knows it");
    }
    assert_eq!(agent.call(9, url).await.0, Kind::CallError, "past the op's few");
    assert_eq!(agent.call(10, "git@git.example.test:group/private.git").await.0, Kind::CallError);
}

/// Two connects at once to the same machine share one start; another transport to a machine of the same name is a
/// connection of its own.
#[tokio::test]
async fn connections_are_told_apart_by_transport_and_shared_by_key() {
    let backends = Arc::new(Backends::new(local()));
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let connector = |starts: Arc<std::sync::atomic::AtomicUsize>| -> Connector {
        Arc::new(move |settings, calls, _| {
            let starts = starts.clone();
            Box::pin(async move {
                starts.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                let (agent, app) = tokio::io::duplex(1 << 16);
                let (r, mut w) = tokio::io::split(agent);
                let facts = RemoteFacts {
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    git_version: None,
                    folder: None,
                    folder_writable: true,
                    folder_exec: true,
                    pid: 1,
                };
                let hello = Hello { protocol: PROTOCOL, agent_version: "9.9.9".into(), facts };
                let mut wire = Vec::new();
                put_frame(&mut wire, Kind::Hello as u8, 0, &serde_json::to_vec(&hello).unwrap());
                w.write_all(&wire).await.unwrap();
                tokio::spawn(async move {
                    let _keep = (r, w);
                    std::future::pending::<()>().await
                });
                let (ar, aw) = tokio::io::split(app);
                Ok((AgentClient::connect(ar, aw, settings, calls).await?, None))
            })
        })
    };
    use gitvolt_remote::bootstrap::Transport;
    let ssh = Transport::ssh("web").unwrap();
    let docker = Transport::docker("web", None).unwrap();
    assert_ne!(ssh.key(), docker.key());
    assert_eq!(crate::open::remote::label_of(&ssh), crate::open::remote::label_of(&docker), "the same name");
    let key = ssh.key();
    let (a, b) = tokio::join!(
        backends.connect(&key, "web", connector(starts.clone())),
        backends.connect(&key, "web", connector(starts.clone())),
    );
    assert!(Arc::ptr_eq(&a.unwrap(), &b.unwrap()), "one connection");
    assert_eq!(starts.load(Ordering::SeqCst), 1, "one start");
    let other = docker.key();
    let c = backends.connect(&other, "web", connector(starts.clone())).await.unwrap();
    assert_eq!((starts.load(Ordering::SeqCst), c.key.as_str()), (2, "docker://web"));
    assert_eq!(backends.keys().len(), 2);
    let ada = Transport::ssh("ada@box").unwrap().key();
    let box_as_ada = Transport::docker("box", Some("ada")).unwrap().key();
    assert_ne!(ada, box_as_ada);
}

/// A reconnect opens again only the repositories a tab still shows, each on its own: one that vanished meanwhile
/// leaves the others open.
#[tokio::test]
async fn a_reconnect_reopens_only_what_tabs_show_each_on_its_own() {
    let backends = Arc::new(Backends::new(local()));
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    agent.open_shop(&backends, &conn).await;
    for (path, id) in [("/srv/docs", 4), ("/srv/gone", 5)] {
        let open = tokio::spawn({
            let (b, c) = (backends.clone(), conn.clone());
            async move { b.open_remote(&c, path.into()).await }
        });
        let (rid, _) = agent.request().await;
        agent.send(Kind::Json, rid, json!({"id": id, "name": "x", "path": path, "worktree": path})).await;
        open.await.unwrap().unwrap();
    }
    // The docs tab closed: forgotten.
    backends.forget_remote(REMOTE_REPOS + 1);
    assert!(backends.remote_label(REMOTE_REPOS + 1).is_none());

    let (agent2, app) = tokio::io::duplex(1 << 20);
    let (r, mut w) = tokio::io::split(agent2);
    let facts = RemoteFacts {
        os: "linux".into(),
        arch: "x86_64".into(),
        git_version: None,
        folder: None,
        folder_writable: true,
        folder_exec: true,
        pid: 2,
    };
    let mut wire = Vec::new();
    let hello = Hello { protocol: PROTOCOL, agent_version: "9.9.9".into(), facts };
    put_frame(&mut wire, Kind::Hello as u8, 0, &serde_json::to_vec(&hello).unwrap());
    w.write_all(&wire).await.unwrap();
    let (ar, aw) = tokio::io::split(app);
    let (calls, _) = backends.calls_for();
    let client = AgentClient::connect(ar, aw, backends.agent_settings(), calls).await.unwrap();
    let mut again = Fake { r, w, inbox: Inbox::default() };
    assert_eq!(again.next().await.0, Kind::Welcome);
    let resume = tokio::spawn({
        let (c, events) = (conn.clone(), backends.events.clone());
        async move { c.resume(client, None, &events).await }
    });
    let mut asked = Vec::new();
    for _ in 0..2 {
        let (id, req) = again.request().await;
        let path = req["params"]["path"].as_str().unwrap().to_string();
        asked.push(path.clone());
        match path.as_str() {
            "/srv/gone" => {
                again.send(Kind::Error, id, serde_json::to_value(GbError::other("not a repository")).unwrap()).await
            }
            _ => again.send(Kind::Json, id, json!({"id": 1, "name": "shop", "path": path, "worktree": path})).await,
        }
    }
    resume.await.unwrap().unwrap();
    asked.sort();
    assert_eq!(asked, ["/srv/gone", "/srv/shop"], "not the closed one");
    assert_eq!(conn.agent_id(REMOTE_REPOS), Some(1), "the shop under its new id");
    assert_eq!(conn.agent_id(REMOTE_REPOS + 2), None, "the gone one says so");
}

/// A request every backend gets (`unwatchAll`) is answered here at once, whatever an agent does: one that never
/// answers holds nothing up past a moment.
#[tokio::test]
async fn a_stalled_agent_holds_up_no_request_every_backend_gets() {
    let backends = Arc::new(Backends::new(local()));
    let (_conn, mut agent) = Fake::connect(&backends, "devbox").await;
    let all = tokio::spawn({
        let b = backends.clone();
        async move { b.dispatch(Request::UnwatchAll).await }
    });
    let (_, req) = agent.request().await;
    assert_eq!(req["method"], "unwatchAll");
    let answered = tokio::time::timeout(ALL_WAIT * 10, all).await.expect("not held up by the agent");
    assert!(answered.unwrap().is_ok());
}

/// A repository's held preview: past Settings' limit on a remote repository, none on one here.
#[test]
fn only_a_remote_repositorys_previews_have_a_limit() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let backends = Arc::new(Backends::new(local()));
        let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
        let open = tokio::spawn({
            let (b, c) = (backends.clone(), conn.clone());
            async move { b.open_remote(&c, "/srv/shop".into()).await }
        });
        let (id, _) = agent.request().await;
        agent
            .send(Kind::Json, id, json!({"id": 1, "name": "shop", "path": "/srv/shop", "worktree": "/srv/shop"}))
            .await;
        open.await.unwrap().unwrap();
        assert_eq!(backends.preview_limit(REMOTE_REPOS), Some(500 * 1024));
        assert_eq!(backends.preview_limit(1), None);
    });
}

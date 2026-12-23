use super::*;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use gitvolt_remote::frame::{Inbox, Kind, put_frame, read_frame};
use gitvolt_remote::{Hello, PROTOCOL, RemoteFacts};
use serde_json::json;
use std::prelude::v1::test;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::broadcast;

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
        Self::connect_as(backends, label, "9.9.9").await
    }

    async fn connect_as(backends: &Backends, label: &str, version: &str) -> (Arc<Connection>, Fake) {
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
        let hello = Hello { protocol: PROTOCOL, agent_version: version.into(), facts };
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

/// An agent from before SHA-256 repositories says there's none at the folder: the app says what it needs, when the
/// folder does hold one.
#[tokio::test]
async fn an_older_agent_that_cant_read_a_sha_256_repository_says_so() {
    let backends = Arc::new(Backends::new(local()));
    let refused =
        || serde_json::to_value(GbError::new(GbErrorKind::NotFound, "Not a git repository: /srv/shop")).unwrap();
    for (version, repo) in [("0.2.0", true), ("0.2.0", false), ("0.3.0", true)] {
        let (conn, mut agent) = Fake::connect_as(&backends, &format!("box {version} {repo}"), version).await;
        let open = tokio::spawn({
            let (b, c) = (backends.clone(), conn.clone());
            async move { b.open_remote(&c, "/srv/shop".into()).await }
        });
        let (id, _) = agent.request().await;
        agent.send(Kind::Error, id, refused()).await;
        if version == "0.2.0" {
            let (id, req) = agent.request().await;
            assert_eq!(req, json!({"method": "listFolders", "params": {"path": "/srv/shop"}}));
            agent
                .send(Kind::Json, id, json!({"path": "/srv/shop", "parent": "/srv", "folders": [], "more": false}))
                .await;
            let (id, req) = agent.request().await;
            assert_eq!(req["params"]["path"], "/srv");
            let shop = json!({"name": "shop", "path": "/srv/shop", "repo": repo});
            agent.send(Kind::Json, id, json!({"path": "/srv", "parent": "/", "folders": [shop], "more": false})).await;
        }
        let e = open.await.unwrap().unwrap_err().message;
        if version == "0.2.0" && repo {
            let want = "The GitVolt agent on box 0.2.0 true (0.2.0) can't open /srv/shop. If it's a SHA-256 repository, it needs agent 0.3.0 or newer.";
            assert_eq!(e, want);
        } else {
            assert_eq!(e, "Not a git repository: /srv/shop");
        }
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

/// The app's request in flight on a fake agent: its task, and the id and JSON the agent got.
async fn asked(
    backends: &Arc<Backends>,
    agent: &mut Fake,
    req: Request,
) -> (tokio::task::JoinHandle<Result<Value, GbError>>, u32, Value) {
    let task = tokio::spawn({
        let b = backends.clone();
        async move { b.dispatch(req).await }
    });
    let (id, v) = agent.request().await;
    (task, id, v)
}

fn fetch(background: bool) -> Request {
    Request::Fetch { repo: REMOTE_REPOS, background, remote: None, mr_head: None }
}

fn op_started(op: u64) -> Value {
    json!({"type": "opStarted", "op": op, "kind": "fetch", "repo": 3, "label": "shop", "interactive": true})
}

fn auth_waiting(prompt: u64, op: u64) -> Value {
    json!({"type": "authWaiting", "prompt": prompt, "op": op, "repo": 3, "text": "Password for 'https://git.example.test': ", "secret": true, "ssh": null})
}

/// The app's events up to the next `refsUpdated` (the test's mark that what it sent before has been through).
async fn until_mark(agent: &mut Fake, events: &mut broadcast::Receiver<AppEvent>) -> Vec<AppEvent> {
    agent.send(Kind::Event, 0, json!({"type": "refsUpdated", "repo": 3})).await;
    let mut got = Vec::new();
    loop {
        match events.recv().await {
            Ok(AppEvent::RefsUpdated { .. }) => return got,
            Ok(e) => got.push(e),
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(e) => panic!("{e}"),
        }
    }
}

fn prompts(events: &[AppEvent]) -> Vec<(u64, u64)> {
    events
        .iter()
        .filter_map(|e| match e {
            AppEvent::AuthWaiting { prompt, op, .. } => Some((*prompt, *op)),
            _ => None,
        })
        .collect()
}

/// What a hostile agent sends about ops and prompts: an op it says started, even "interactive", or says runs for a
/// request the app never sent, a background fetch's or a read's, is shown but its credential prompts never are (they'd
/// look like the app's own). Only an op of one of the user's requests still waiting gets its prompt, which says the
/// machine; a few ops per request; and once the request is answered, its op's prompts are refused again. Op and
/// prompt ids past the agent's bits (which would be another connection's) are dropped.
#[tokio::test]
async fn a_prompt_shows_only_for_an_op_of_the_users_request_while_it_waits() {
    let backends = Arc::new(Backends::new(local()));
    let (other, _second) = Fake::connect(&backends, "build-02").await;
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    assert_eq!((other.number, conn.number), (1, 2));
    let mut events = backends.remote_events();
    agent.open_shop(&backends, &conn).await;
    // Made up: no request named, or one the app never sent.
    agent.send(Kind::Event, 0, op_started(9)).await;
    agent.send(Kind::Event, 0, auth_waiting(1, 9)).await;
    agent.send(Kind::Event, 77, op_started(10)).await;
    agent.send(Kind::Event, 0, auth_waiting(2, 10)).await;
    // GitVolt's own background fetch, and a read, sent and waiting: not the user's.
    let (_bg, bg, req) = asked(&backends, &mut agent, fetch(true)).await;
    assert_eq!(req["params"]["background"], true);
    agent.send(Kind::Event, bg, op_started(11)).await;
    agent.send(Kind::Event, 0, auth_waiting(3, 11)).await;
    let (_read, read, _) = asked(&backends, &mut agent, Request::Sidebar { repo: REMOTE_REPOS }).await;
    agent.send(Kind::Event, read, op_started(12)).await;
    agent.send(Kind::Event, 0, auth_waiting(4, 12)).await;
    // Another connection's ids, forged: connection 1's op 5.
    let forged = (1u64 << OP_BITS) | 5;
    agent.send(Kind::Event, 0, op_started(forged)).await;
    agent.send(Kind::Event, 0, auth_waiting(forged, forged)).await;
    let before = until_mark(&mut agent, &mut events).await;
    assert_eq!(prompts(&before), [], "{before:?}");
    assert_eq!(before.len(), 4, "the made-up ops show, not the forged one: {before:?}");

    // The user's fetch, and its prompt.
    let (user_fetch, user, _) = asked(&backends, &mut agent, fetch(false)).await;
    agent.send(Kind::Event, user, op_started(7)).await;
    agent.send(Kind::Event, 0, auth_waiting(5, 7)).await;
    // Its few ops: the rest of them get no prompt.
    for op in 20..20 + u64::from(OPS_PER_REQUEST) {
        agent.send(Kind::Event, user, op_started(op)).await;
        agent.send(Kind::Event, 0, auth_waiting(op + 100, op)).await;
    }
    let during = prompts(&until_mark(&mut agent, &mut events).await);
    let ours = |id: u64| (2 << OP_BITS) | id;
    let expected: Vec<(u64, u64)> = [(5, 7), (120, 20), (121, 21), (122, 22)].map(|(p, o)| (ours(p), ours(o))).into();
    assert_eq!(during, expected, "the op, and three more of the request's");
    assert_eq!(backends.prompt_host(ours(5)).as_deref(), Some("devbox"), "the prompt says the machine");
    assert_eq!(crate::feedback::auth::asks("devbox"), "devbox asks:");
    assert_eq!(backends.prompt_host(5), None, "one of this machine's own");

    // Answered: its op's prompts are refused, though the agent never said it finished; its end still comes.
    agent.send(Kind::Json, user, json!({"outcome": "fetched"})).await;
    user_fetch.await.unwrap().unwrap();
    agent.send(Kind::Event, 0, auth_waiting(6, 7)).await;
    agent.send(Kind::Event, 0, json!({"type": "opFinished", "op": 7, "kind": "fetch", "repo": 3, "outcome": "ok", "message": null, "command": null})).await;
    let after = until_mark(&mut agent, &mut events).await;
    assert_eq!(prompts(&after), [], "{after:?}");
    assert!(matches!(after[..], [AppEvent::OpFinished { op, .. }] if op == ours(7)), "{after:?}");
}

/// An agent that never says its ops finished (or whose ends the app missed) fills the ops the app follows: the ones
/// of no request still waiting are let go, and the user's next op still gets its prompt.
#[tokio::test]
async fn ops_whose_end_never_came_dont_crowd_out_the_users_next_one() {
    let backends = Arc::new(Backends::new(local()));
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    let mut events = backends.remote_events();
    agent.open_shop(&backends, &conn).await;
    // A few at a time, so neither the client's events nor the app's fall behind.
    for batch in (1000..1000 + MAX_OPS as u64).collect::<Vec<_>>().chunks(32) {
        for op in batch {
            agent.send(Kind::Event, 0, op_started(*op)).await;
        }
        until_mark(&mut agent, &mut events).await;
    }
    assert_eq!(conn.seen().running.len(), MAX_OPS, "full");
    let (_fetch, user, _) = asked(&backends, &mut agent, fetch(false)).await;
    agent.send(Kind::Event, user, op_started(7)).await;
    agent.send(Kind::Event, 0, auth_waiting(1, 7)).await;
    let got = until_mark(&mut agent, &mut events).await;
    assert_eq!(prompts(&got), [((1 << OP_BITS) | 1, (1 << OP_BITS) | 7)], "{got:?}");

    let mut seen = Seen::default();
    seen.running.insert(1, None);
    seen.running.insert(2, Some(4));
    seen.prompts.insert(9, 1);
    seen.prompts.insert(8, 2);
    seen.expire();
    assert_eq!((seen.running.len(), seen.prompts.keys().collect::<Vec<_>>()), (1, vec![&8]));
}

/// The agent's `forgeSshUrl` call: answered only while an op of one of the user's requests runs, one at a time, a few
/// per request however many ops the agent says it ran for it, and never once it's answered.
#[tokio::test]
async fn the_agents_ssh_url_call_is_answered_only_while_the_users_request_waits() {
    let backends = Arc::new(Backends::new(local()));
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    agent.open_shop(&backends, &conn).await;
    let mut events = backends.remote_events();
    let url = "https://git.example.test/group/private.git";
    assert_eq!(agent.call(1, url).await.0, Kind::CallError, "unsolicited");
    // Its own "interactive" op, and a background fetch's: not the user's.
    agent.send(Kind::Event, 0, op_started(3)).await;
    let (_bg, bg, _) = asked(&backends, &mut agent, fetch(true)).await;
    agent.send(Kind::Event, bg, op_started(4)).await;
    until_mark(&mut agent, &mut events).await;
    assert_eq!(agent.call(2, url).await.0, Kind::CallError, "the agent's own op, and a background fetch");

    let (user_fetch, user, _) = asked(&backends, &mut agent, fetch(false)).await;
    agent.send(Kind::Event, user, op_started(5)).await;
    until_mark(&mut agent, &mut events).await;
    for id in 3..3 + SSH_URLS_PER_REQUEST {
        let (kind, answer) = agent.call(id, url).await;
        assert_eq!((kind, answer), (Kind::CallJson, Value::Null), "no account here knows it");
    }
    assert_eq!(agent.call(9, url).await.0, Kind::CallError, "past the request's few");
    // The old way round the few: the op ends, another starts for the same request.
    agent.send(Kind::Event, 0, json!({"type": "opFinished", "op": 5, "kind": "fetch", "repo": 3, "outcome": "ok", "message": null, "command": null})).await;
    agent.send(Kind::Event, user, op_started(6)).await;
    until_mark(&mut agent, &mut events).await;
    assert_eq!(agent.call(10, url).await.0, Kind::CallError, "still the request's few");
    agent.send(Kind::Json, user, json!({"outcome": "fetched"})).await;
    user_fetch.await.unwrap().unwrap();

    // A new request of the user's: its own few, and an SSH URL refused whatever.
    let (_again, user, _) = asked(&backends, &mut agent, fetch(false)).await;
    agent.send(Kind::Event, user, op_started(8)).await;
    until_mark(&mut agent, &mut events).await;
    assert_eq!(agent.call(11, "git@git.example.test:group/private.git").await.0, Kind::CallError);
    assert_eq!(agent.call(12, url).await.0, Kind::CallJson);
}

/// A repository's last tab closing while another tab opens it again: the open keeps it (it isn't forgotten under the
/// new tab); with no open since, it's forgotten.
#[tokio::test]
async fn a_close_racing_an_open_of_the_same_repository_keeps_it() {
    let backends = Arc::new(Backends::new(local()));
    let (conn, mut agent) = Fake::connect(&backends, "devbox").await;
    agent.open_shop(&backends, &conn).await;
    let closed = backends.remote_opens(REMOTE_REPOS);
    assert!(closed.is_some());
    agent.open_shop(&backends, &conn).await;
    assert!(!backends.forget_remote(REMOTE_REPOS, closed), "opened again since");
    assert_eq!(conn.agent_id(REMOTE_REPOS), Some(3), "still open");
    let now = backends.remote_opens(REMOTE_REPOS);
    assert!(backends.forget_remote(REMOTE_REPOS, now));
    assert_eq!((conn.agent_id(REMOTE_REPOS), backends.remote_label(REMOTE_REPOS)), (None, None));
    assert!(backends.forget_remote(1, None), "one of this machine's: nothing to keep");
}

/// A connection's session is the same after the app restarts (the data folder keeps it, by connection key), so the
/// agent it left running is stopped by the next; another connection has its own.
#[test]
fn a_connections_session_outlives_the_app() {
    let data = std::env::temp_dir().join(format!("gitvolt-sessions-{}", std::process::id()));
    let api = || Api::new(GitCli::new(Arc::new(CommandLog::new(10))), None).with_data_dir(data.clone());
    let first = session_for(&api(), "ssh://ada@build-01");
    assert!(first.len() == 16 && first.bytes().all(|b| b.is_ascii_hexdigit()), "{first}");
    assert_eq!(session_for(&api(), "ssh://ada@build-01"), first, "after a restart");
    assert_ne!(session_for(&api(), "docker://web"), first);
    let _ = std::fs::remove_dir_all(&data);
}

/// A remote repository's settings go by its connection and its path there, never a path of this machine's; those
/// kept under `host:path` move.
#[test]
fn a_remote_repositorys_settings_go_by_its_connection() {
    assert_eq!(profile_key("ssh://ada@build-01:2222", "/srv/shop"), "ssh://ada@build-01:2222/srv/shop");
    let mut profile = json!({"repos": {"build-01:/srv/shop": {"mrFilter": "mine"}, "/srv/shop": {"mrFilter": "all"}}});
    let key = profile_key("ssh://ada@build-01", "/srv/shop");
    assert!(crate::app::move_repo_settings(&mut profile, "build-01:/srv/shop", &key));
    assert_eq!(profile["repos"][&key]["mrFilter"], "mine");
    assert_eq!(profile["repos"]["/srv/shop"]["mrFilter"], "all", "this machine's own stays");
    assert!(!crate::app::move_repo_settings(&mut profile, "/srv/shop", &key), "never over one there");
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
    let opens = backends.remote_opens(REMOTE_REPOS + 1);
    assert!(backends.forget_remote(REMOTE_REPOS + 1, opens));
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

use super::*;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use gitvolt_remote::frame::{Inbox, Kind, put_frame, read_frame};
use gitvolt_remote::{Hello, PROTOCOL, RemoteFacts};
use serde_json::json;
use std::prelude::v1::test;
use tokio::io::{AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};

#[cfg(unix)]
pub(crate) mod agent;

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
        let client = AgentClient::connect(ar, aw, backends.agent_settings(), backends.calls()).await.unwrap();
        let mut fake = Fake { r, w, inbox: Inbox::default() };
        assert_eq!(fake.next().await.0, Kind::Welcome);
        (backends.adopt(label, client, None), fake)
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

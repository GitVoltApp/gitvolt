//! The built agent as a child process, over its stdin and stdout, against fictional repositories:
//! what the app will do through `ssh host gitvolt-agent --stdio`, on a local pipe. The tests live
//! here, not in the harness, because only this package's tests get the agent binary built for them
//! (`CARGO_BIN_EXE_gitvolt-agent`).

use gitvolt_core::error::{ErrorDetail, GbErrorKind};
use gitvolt_core::events::AppEvent;
use gitvolt_core::testing::{TestRepo, fixtures, isolated_git_env};
use gitvolt_remote::frame::{Inbox, Kind, Message, put_frame, read_frame};
use gitvolt_remote::{AgentClient, AgentEvent, AgentSettings, Call, CallHandler, Hello, PROTOCOL, Welcome};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::broadcast;

ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn isolate_from_the_host_git_config() {
        // SAFETY: before `main`, so on the only thread.
        unsafe { gitvolt_core::testing::isolate_this_process() }
    }
}

const WAIT: Duration = Duration::from_secs(30);

/// The agent's folder, private as the bootstrap makes it.
fn folder() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    // The temp folder may let other accounts in, and hands that down: only this user, then.
    #[cfg(windows)]
    {
        // Not %USERDOMAIN%: under sshd it's the workgroup's name.
        let whoami = std::process::Command::new("whoami").output().unwrap();
        let user = format!("{}:(OI)(CI)F", String::from_utf8_lossy(&whoami.stdout).trim());
        let icacls = std::process::Command::new("icacls")
            .arg(root.path())
            .args(["/inheritance:r", "/grant:r", &user])
            .output()
            .unwrap();
        assert!(icacls.status.success(), "{icacls:?}");
    }
    root
}

fn agent(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gitvolt-agent"));
    cmd.args(["--stdio", "--no-login-shell", "--root"]).arg(root).envs(isolated_git_env()).kill_on_drop(true);
    cmd
}

struct Running {
    client: AgentClient,
    child: Child,
    root: tempfile::TempDir,
}

async fn start(calls: CallHandler) -> Running {
    let root = folder();
    let (client, child) = AgentClient::spawn(&mut agent(root.path()), AgentSettings::default(), calls).await.unwrap();
    Running { client, child, root }
}

async fn open(client: &AgentClient, r: &TestRepo) -> (u32, String) {
    let v = client.dispatch(&json!({"method": "openRepo", "params": {"path": r.path()}})).await.unwrap();
    (v["id"].as_u64().unwrap() as u32, v["worktree"].as_str().unwrap().to_string())
}

/// The first event `pick` takes.
async fn event<T>(rx: &mut broadcast::Receiver<AgentEvent>, mut pick: impl FnMut(AgentEvent) -> Option<T>) -> T {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(t) = pick(rx.recv().await.unwrap()) {
                return t;
            }
        }
    })
    .await
    .expect("the event came")
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_reads_writes_and_undoes_through_the_agent() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let a = start(gitvolt_remote::refuse_calls()).await;
    assert_eq!(a.client.hello().facts.folder.as_deref(), Some(a.root.path().to_str().unwrap()));
    let (repo, worktree) = open(&a.client, &r).await;

    let full =
        a.client.dispatch(&json!({"method": "graph", "params": {"repo": repo, "limit": 2000, "since": 0}})).await;
    let full = full.unwrap();
    assert_eq!(full["kind"], "full", "{full}");
    let version = full["version"].as_u64().unwrap();
    assert!(full["graph"]["rows"].as_array().unwrap().len() >= 6);

    let wip = json!({"kind": "wip", "worktree": worktree, "staged": false});
    let files = a.client.dispatch(&json!({"method": "fileList", "params": {"repo": repo, "spec": wip}})).await.unwrap();
    let file = files["files"].as_array().unwrap().iter().find(|f| f["path"] == "file_1.txt").expect("the WIP change");
    let diff = json!({"repo": repo, "path": "file_1.txt", "old": file["old"], "new": file["new"], "force": false});
    let diff = a.client.dispatch(&json!({"method": "diffContents", "params": diff})).await.unwrap();
    assert!(diff.to_string().contains("main change"), "{diff}");

    let head = r.git(&["rev-parse", "HEAD"]);
    let scope = json!({"repo": repo, "worktree": worktree});
    let stage = json!({"repo": repo, "worktree": worktree, "paths": ["file_1.txt"]});
    a.client.dispatch(&json!({"method": "stage", "params": stage})).await.unwrap();
    let commit = json!({"repo": repo, "worktree": worktree, "summary": "Main change"});
    let done = a.client.dispatch(&json!({"method": "commit", "params": commit})).await.unwrap();
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Main change");
    let entry = done["journal"]["undo"]["entry"].as_u64().expect("the commit can be undone");

    let since = json!({"repo": repo, "limit": 2000, "since": version});
    let delta = a.client.dispatch(&json!({"method": "graph", "params": since})).await.unwrap();
    assert_eq!((delta["kind"].as_str(), delta["since"].as_u64()), (Some("delta"), Some(version)), "{delta}");
    assert!(delta.to_string().len() < full.to_string().len());

    let mut undo = scope.clone();
    undo["entry"] = json!(entry);
    a.client.dispatch(&json!({"method": "undo", "params": undo})).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    let staged = json!({"kind": "wip", "worktree": worktree, "staged": true});
    let status = a.client.dispatch(&json!({"method": "fileList", "params": {"repo": repo, "spec": staged}})).await;
    assert!(status.unwrap().to_string().contains("file_1.txt"), "the change is back, staged as it was");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_watcher_sees_a_file_change() {
    let r = TestRepo::new();
    r.commit("Initial commit");
    let a = start(gitvolt_remote::refuse_calls()).await;
    let (repo, _) = open(&a.client, &r).await;
    let mut events = a.client.subscribe();
    a.client.dispatch(&json!({"method": "watchRepo", "params": {"repo": repo}})).await.unwrap();
    r.write("notes.txt", "a new file\n");
    event(&mut events, |e| matches!(e.event, AppEvent::RepoChanged { repo: r, .. } if r == repo).then_some(())).await;
}

/// A tiny HTTPS server whose every answer is 401: git asks for credentials, through askpass.
fn https_401() -> u16 {
    use std::io::{BufRead, BufReader, Write};
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap().self_signed(&key).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()))
        .unwrap();
    let config = Arc::new(config);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let config = config.clone();
            std::thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, stream);
                let mut reader = BufReader::new(&mut tls);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let _ = write!(
                    tls,
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = tls.flush();
            });
        }
    });
    port
}

/// Askpass on the remote, and its call back into the app: an HTTPS prompt's "Use SSH instead"
/// asks the app for the forge's SSH URL. The fetch's op names the fetch's request (what the app
/// takes its prompt for); it waits on its prompt meanwhile, and a request sent after it is
/// answered first.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_calls_back_into_the_app_and_later_requests_answer_first() {
    let port = https_401();
    let url = format!("https://127.0.0.1:{port}/fleet/station.git");
    let ssh = "ssh://git@127.0.0.1:2222/fleet/station.git";
    let r = TestRepo::new();
    r.commit("Initial commit");
    r.git(&["remote", "add", "origin", &url]);
    r.git(&["config", "http.sslVerify", "false"]);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let calls: CallHandler = {
        let asked = asked.clone();
        Arc::new(move |call: Call| {
            asked.lock().unwrap().push(call);
            Box::pin(async move { Ok(json!(ssh)) })
        })
    };
    let a = start(calls).await;
    let (repo, _) = open(&a.client, &r).await;
    let mut events = a.client.subscribe();
    let (sent_tx, sent) = tokio::sync::oneshot::channel();
    let fetch = tokio::spawn({
        let client = a.client.clone();
        async move {
            let fetch = json!({"method": "fetch", "params": {"repo": repo, "background": false, "remote": "origin"}});
            client
                .dispatch_noting(&fetch, |id| {
                    let _ = sent_tx.send(id);
                })
                .await
        }
    });
    let request = sent.await.unwrap();
    let started = event(&mut events, |e| matches!(e.event, AppEvent::OpStarted { .. }).then_some(e.request)).await;
    assert_eq!(started, request, "the op names the fetch's request");
    let (prompt, offer) = event(&mut events, |e| match e.event {
        AppEvent::AuthWaiting { prompt, ssh, .. } => Some((prompt, ssh)),
        _ => None,
    })
    .await;
    assert_eq!(*asked.lock().unwrap(), [Call::ForgeSshUrl { url: url.clone() }]);
    let offer = offer.expect("the prompt offers SSH");
    assert_eq!((offer.remote.as_str(), offer.url.as_str()), ("origin", ssh));

    let info = a.client.dispatch(&json!({"method": "repoInfo", "params": {"repo": repo}})).await.unwrap();
    assert!(info.to_string().contains(&url), "{info}");
    assert!(!fetch.is_finished(), "the fetch, asked first, still waits on its prompt");

    a.client.dispatch(&json!({"method": "authUseSsh", "params": {"prompt": prompt}})).await.unwrap();
    let err = tokio::time::timeout(WAIT, fetch).await.unwrap().unwrap().unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled, "{err:?}");
    let Some(ErrorDetail::UseSsh { remotes }) = err.detail else { panic!("{err:?}") };
    assert_eq!(remotes[0].url, ssh);
}

/// A hook's megabyte of output, on one line: its error comes cut to what the app reads of one, its head kept
/// (and its stderr's tail), as do its op's output and end; the connection goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_hooks_megabyte_of_output_comes_cut_and_the_connection_goes_on() {
    let r = TestRepo::new();
    r.commit("Initial commit");
    r.hook(
        "pre-commit",
        "#!/bin/sh\nhead -c 1048576 /dev/zero | tr '\\0' x >&2\necho >&2\necho 'lint failed' >&2\nexit 1\n",
    );
    let a = start(gitvolt_remote::refuse_calls()).await;
    let (repo, worktree) = open(&a.client, &r).await;
    r.write("notes.txt", "a new file\n");
    let stage = json!({"repo": repo, "worktree": worktree, "paths": ["notes.txt"]});
    a.client.dispatch(&json!({"method": "stage", "params": stage})).await.unwrap();
    let mut events = a.client.subscribe();
    let commit = json!({"repo": repo, "worktree": worktree, "summary": "Main change"});
    let err = a.client.dispatch(&json!({"method": "commit", "params": commit})).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::HookFailed, "{}", err.message);
    assert!(err.message.starts_with("xxxx") && err.message.contains("more bytes)"), "{}", &err.message[..80]);
    let small = gitvolt_remote::client::MAX_SMALL;
    assert!(err.message.len() < small, "{}", err.message.len());
    if let Some(stderr) = &err.stderr {
        assert!(stderr.len() < small, "{}", stderr.len());
    }
    let output = event(&mut events, |e| match e.event {
        AppEvent::OpOutput { line, .. } => Some(line),
        _ => None,
    })
    .await;
    assert!(output.len() < small, "{}", output.len());
    event(&mut events, |e| matches!(e.event, AppEvent::OpFinished { .. }).then_some(())).await;
    let info = a.client.dispatch(&json!({"method": "repoInfo", "params": {"repo": repo}})).await;
    assert!(info.is_ok(), "still connected: {info:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_request_is_refused_clearly() {
    let a = start(gitvolt_remote::refuse_calls()).await;
    for (req, method) in [
        (json!({"method": "forgeAccounts"}), "forgeAccounts"),
        (json!({"method": "pickFolder", "params": {}}), "pickFolder"),
    ] {
        let err = a.client.dispatch(&req).await.unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput);
        assert_eq!(err.message, format!("{method} isn't served by the remote agent: it runs in the app"));
    }
    let err = a.client.dispatch(&json!({"method": "launchMissiles"})).await.unwrap_err();
    assert!(err.message.starts_with("not a request this agent knows"), "{}", err.message);
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_from_the_app_reach_the_core() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let a = start(gitvolt_remote::refuse_calls()).await;
    let (repo, _) = open(&a.client, &r).await;
    let fetch = json!({"method": "fetch", "params": {"repo": repo, "background": false, "remote": "origin"}});
    let prune_args = async || {
        let log = a.client.dispatch(&json!({"method": "commandLog"})).await.unwrap();
        let is_fetch = |e: &&Value| e["args"].as_array().unwrap().iter().any(|a| a == "fetch");
        let fetches = log.as_array().unwrap().iter().filter(is_fetch).cloned().collect::<Vec<_>>();
        let last = fetches.last().unwrap()["args"].as_array().unwrap().clone();
        last.iter().filter_map(|a| a.as_str()).filter(|a| a.ends_with("prune")).map(String::from).collect::<Vec<_>>()
    };
    a.client.dispatch(&fetch).await.unwrap();
    assert_eq!(prune_args().await, ["--prune"]);
    a.client.set_settings(AgentSettings { prune: false, ..AgentSettings::default() }).unwrap();
    a.client.dispatch(&fetch).await.unwrap();
    assert_eq!(prune_args().await, ["--no-prune"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_stdin_ends_the_agent() {
    let mut a = start(gitvolt_remote::refuse_calls()).await;
    a.client.close();
    let status = tokio::time::timeout(WAIT, a.child.wait()).await.unwrap().unwrap();
    assert!(status.success(), "{status:?}");
    assert_eq!(a.client.disconnected().await.kind, GbErrorKind::Network);
}

/// The pipe frame by frame, without the client.
struct Raw {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    inbox: Inbox,
    _root: tempfile::TempDir,
}

impl Raw {
    fn start() -> Raw {
        let root = folder();
        let mut child =
            agent(root.path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        Raw { child, stdin, stdout, inbox: Inbox::default(), _root: root }
    }

    async fn send(&mut self, kind: Kind, id: u32, payload: &Value) {
        let mut wire = Vec::new();
        put_frame(&mut wire, kind as u8, id, &serde_json::to_vec(payload).unwrap());
        self.stdin.write_all(&wire).await.unwrap();
    }

    /// The next frame's message once whole, and whether this frame was its last.
    async fn frame(&mut self) -> Option<(Kind, u32, Option<Message>)> {
        let f = tokio::time::timeout(WAIT, read_frame(&mut self.stdout)).await.unwrap().unwrap()?;
        let kind = Kind::from_byte(f.kind).unwrap();
        let id = f.id;
        Some((kind, id, self.inbox.push(f).unwrap()))
    }

    async fn message(&mut self) -> Message {
        loop {
            if let (_, _, Some(m)) = self.frame().await.expect("a message") {
                return m;
            }
        }
    }

    /// Request `id`'s reply, past any event.
    async fn reply(&mut self, id: u32) -> Message {
        loop {
            let m = self.message().await;
            if m.id == id && m.kind != Kind::Event {
                return m;
            }
        }
    }

    async fn hello(&mut self) -> Hello {
        let m = self.message().await;
        assert_eq!(m.kind, Kind::Hello);
        serde_json::from_slice(&m.payload).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_big_answer_goes_in_chunks_while_a_small_one_completes() {
    let r = TestRepo::new();
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let noise: Vec<u8> = (0..8 << 20)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect();
    r.write_bytes("telemetry.bin", &noise);
    r.git(&["add", "telemetry.bin"]);
    r.git(&["commit", "-q", "-m", "Telemetry capture"]);
    let head = r.git(&["rev-parse", "HEAD"]);

    let mut raw = Raw::start();
    let hello = raw.hello().await;
    assert_eq!((hello.protocol, hello.facts.os.as_str()), (PROTOCOL, std::env::consts::OS));
    assert!(hello.facts.folder_writable && hello.facts.folder_exec, "{hello:?}");
    assert!(hello.facts.git_version.as_deref().is_some_and(|v| v.starts_with("git version")), "{hello:?}");
    let welcome = Welcome { protocol: PROTOCOL, settings: AgentSettings::default() };
    raw.send(Kind::Welcome, 0, &serde_json::to_value(welcome).unwrap()).await;
    raw.send(Kind::Request, 1, &json!({"method": "openRepo", "params": {"path": r.path()}})).await;
    let opened: Value = serde_json::from_slice(&raw.reply(1).await.payload).unwrap();
    let repo = opened["id"].as_u64().unwrap();

    let side = json!({"kind": "atCommit", "commit": head});
    raw.send(
        Kind::Request,
        2,
        &json!({"method": "blobBytes", "params": {"repo": repo, "path": "telemetry.bin", "side": side}}),
    )
    .await;
    // Its first chunk is out: ask for something small.
    loop {
        if let Some((Kind::Bytes, 2, _)) = raw.frame().await {
            break;
        }
    }
    raw.send(Kind::Request, 3, &json!({"method": "remotes", "params": {"repo": repo}})).await;
    let (mut chunks, mut small_after) = (1, None);
    let big = loop {
        // A slow link until the small reply is in: the agent has time to answer it meanwhile.
        if small_after.is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        match raw.frame().await.unwrap() {
            (Kind::Bytes, 2, done) => {
                chunks += 1;
                if let Some(m) = done {
                    break m;
                }
            }
            (Kind::Json, 3, Some(_)) => small_after = Some(chunks),
            _ => {}
        }
    };
    assert_eq!(big.payload, noise);
    assert_eq!(chunks, (8 << 20) / gitvolt_remote::frame::CHUNK);
    let small_after = small_after.expect("the small reply came before the big one's last chunk");
    assert!(small_after < chunks / 4, "the small reply waited behind {small_after} of {chunks} chunks");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_of_another_protocol_is_refused_cleanly() {
    let mut raw = Raw::start();
    raw.hello().await;
    raw.send(Kind::Welcome, 0, &json!({"protocol": 999, "settings": {"future": true}})).await;
    let refusal = raw.message().await;
    assert_eq!((refusal.kind, refusal.id), (Kind::Error, 0));
    let err: gitvolt_core::error::GbError = serde_json::from_slice(&refusal.payload).unwrap();
    assert!(err.message.contains(&format!("speaks protocol {PROTOCOL}, and the app 999")), "{}", err.message);
    assert!(raw.frame().await.is_none(), "then the pipe closes");
    let status = tokio::time::timeout(WAIT, raw.child.wait()).await.unwrap().unwrap();
    assert_eq!(status.code(), Some(2));
    let mut stderr = String::new();
    raw.child.stderr.take().unwrap().read_to_string(&mut stderr).await.unwrap();
    assert!(stderr.contains("and the app 999"), "{stderr}");
}

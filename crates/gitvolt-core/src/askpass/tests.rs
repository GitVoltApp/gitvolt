use super::*;
use crate::events::OpKind;

async fn server() -> (tempfile::TempDir, Arc<AskpassServer>, Arc<OpRegistry>, EventBus) {
    let dir = tempfile::tempdir().unwrap();
    let ops = Arc::new(OpRegistry::default());
    let bus = EventBus::new();
    let s = AskpassServer::start(dir.path(), "/bin/false".into(), ops.clone(), bus.clone()).await.unwrap();
    (dir, s, ops, bus)
}

async fn ask(s: &AskpassServer, token: &str, op: u64, prompt: &str) -> i32 {
    let (path, token, prompt) = (s.socket_path().to_path_buf(), token.to_string(), prompt.to_string());
    tokio::task::spawn_blocking(move || client(&path, &token, op, &prompt, &mut Vec::new())).await.unwrap()
}

#[test]
fn classifies_secret_prompts() {
    assert!(!is_secret("Username for 'https://gitlab.example.com': "));
    assert!(is_secret("Password for 'https://ada@gitlab.example.com': "));
    assert!(is_secret("Enter passphrase for key '/home/ada/.ssh/id_ed25519': "));
    assert!(!is_secret("Are you sure you want to continue connecting (yes/no/[fingerprint])? "));
}

#[test]
fn classifies_https_credential_prompts() {
    let origin = |p: &str| https_prompt_origin(p);
    assert_eq!(origin("Username for 'https://gitlab.example.com': ").as_deref(), Some("gitlab.example.com"));
    assert_eq!(origin("Password for 'https://ada@GitLab.example.com': ").as_deref(), Some("gitlab.example.com"));
    assert_eq!(origin("Username for 'https://gitlab.example.com:8443': ").as_deref(), Some("gitlab.example.com:8443"));
    assert_eq!(origin("Username for 'https://gitlab.example.com:443': ").as_deref(), Some("gitlab.example.com"));
    assert_eq!(
        origin("Username for 'https://gitlab.example.com/group/project.git': ").as_deref(),
        Some("gitlab.example.com"),
        "credential.useHttpPath"
    );
    for none in [
        "Username for 'http://gitlab.example.com': ",
        "Enter passphrase for key '/home/ada/.ssh/id_ed25519': ",
        "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
        "Enter PIN for authenticator: ",
        "git@gitlab.example.com's password: ",
        "Password: ",
    ] {
        assert_eq!(origin(none), None, "{none}");
    }
}

fn op_remote(name: &str, url: &str, settable: bool) -> OpRemote {
    OpRemote { name: name.into(), url: url.into(), settable }
}

#[test]
fn a_prompt_is_tied_to_the_first_https_remote_on_its_host() {
    let remotes = [
        op_remote("mirror", "git@gitlab.example.com:group/project.git", true),
        op_remote("origin", "https://gitlab.example.com/group/project.git", true),
        op_remote("upstream", "https://gitlab.example.com/group/upstream.git", true),
        op_remote("ported", "https://ada@gitlab.example.com:8443/group/project.git", true),
        op_remote("aliased", "https://code.example.com/group/project.git", false),
    ];
    let tied = |origin: &str| tied_remote(&remotes, origin).map(|r| r.name.as_str());
    assert_eq!(tied("gitlab.example.com"), Some("origin"), "the first of two on the host; never the SSH one");
    assert_eq!(tied("gitlab.example.com:8443"), Some("ported"), "the port tells them apart");
    assert_eq!(tied("code.example.com"), None, "set-url can't switch a rewritten URL");
    assert_eq!(tied("github.com"), None, "no remote of the op is there");
    assert_eq!(tied_remote(&[], "gitlab.example.com"), None, "an op without remotes (a clone)");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_https_prompt_offers_ssh_and_use_ssh_cancels_it_onto_the_op() {
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Push, Some(1), true);
    op.set_remotes(vec![op_remote("origin", "https://gitlab.example.com/group/project.git", true)]);
    let s2 = s.clone();
    let answering = tokio::spawn(async move {
        let AppEvent::AuthWaiting { prompt, ssh, .. } = rx.recv().await.unwrap() else {
            panic!("expected authWaiting")
        };
        assert_eq!(
            ssh,
            Some(SshOffer { remote: "origin".into(), url: "git@gitlab.example.com:group/project.git".into() })
        );
        s2.use_ssh(prompt).unwrap();
        assert_eq!(rx.recv().await.unwrap(), AppEvent::AuthResolved { prompt });
        // An ssh question offers nothing, and can't be switched.
        let AppEvent::AuthWaiting { prompt, ssh, .. } = rx.recv().await.unwrap() else {
            panic!("expected authWaiting")
        };
        assert_eq!(ssh, None);
        assert_eq!(s2.use_ssh(prompt).unwrap_err().kind, GbErrorKind::InvalidInput);
        s2.answer(prompt, None).unwrap();
    });
    assert_eq!(
        ask(&s, &s.token, op.id, "Username for 'https://gitlab.example.com': ").await,
        1,
        "the prompt is cancelled"
    );
    assert!(op.prompt_cancelled());
    assert_eq!(
        op.ssh_switches(),
        [SshOffer { remote: "origin".into(), url: "git@gitlab.example.com:group/project.git".into() }]
    );
    assert_eq!(ask(&s, &s.token, op.id, "Enter passphrase for key '/home/ada/.ssh/id_ed25519': ").await, 1);
    answering.await.unwrap();
    assert!(s.use_ssh(9999).is_err(), "unknown prompt ids are rejected");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_forges_ssh_url_comes_first() {
    let (_d, s, ops, bus) = server().await;
    s.set_forge_ssh_url(Arc::new(|url: String| {
        Box::pin(async move {
            url.contains("group/project").then(|| "ssh://git@gitlab.example.com:2222/group/project.git".to_string())
        })
    }));
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Fetch, Some(1), true);
    op.set_remotes(vec![
        op_remote("origin", "https://gitlab.example.com/group/project.git", true),
        op_remote("other", "https://gitlab.other.example/x/y", true),
    ]);
    let s2 = s.clone();
    let answering = tokio::spawn(async move {
        let mut offers = Vec::new();
        for _ in 0..2 {
            let AppEvent::AuthWaiting { prompt, ssh, .. } = rx.recv().await.unwrap() else {
                panic!("expected authWaiting")
            };
            offers.push(ssh.map(|o| o.url));
            s2.answer(prompt, None).unwrap();
            rx.recv().await.unwrap();
        }
        offers
    });
    ask(&s, &s.token, op.id, "Username for 'https://gitlab.example.com': ").await;
    ask(&s, &s.token, op.id, "Password for 'https://ada@gitlab.other.example': ").await;
    assert_eq!(
        answering.await.unwrap(),
        [
            Some("ssh://git@gitlab.example.com:2222/group/project.git".into()),
            Some("git@gitlab.other.example:x/y.git".into())
        ],
        "the forge's, else derived"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn socket_is_private_and_env_names_it() {
    let (_d, s, _ops, _bus) = server().await;
    #[cfg(unix)]
    {
        assert_eq!(crate::platform::fs::mode(&std::fs::metadata(s.socket_path()).unwrap()) & 0o777, 0o600);
    }
    let name = s.socket_path().file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with(&format!("gitvolt-askpass-{}-", std::process::id())) && name.ends_with(".sock"), "{name}");
    let env = s.env_for(Some(7));
    let get = |k: &str| env.iter().find(|(a, _)| a == k).map(|(_, v)| v.to_string_lossy().into_owned());
    assert_eq!(get("GIT_ASKPASS").as_deref(), Some("/bin/false"));
    assert_eq!(get("SSH_ASKPASS").as_deref(), Some("/bin/false"));
    // "force", not "prefer": with "prefer", ssh uses askpass only when DISPLAY (or
    // WAYLAND_DISPLAY) is set, and otherwise reads the terminal.
    assert_eq!(get("SSH_ASKPASS_REQUIRE").as_deref(), Some("force"));
    assert_eq!(get(ENV_SOCKET).as_deref(), Some(s.socket_path().to_str().unwrap()));
    assert_eq!(get(ENV_OP).as_deref(), Some("7"));
    let token = get(ENV_TOKEN).unwrap();
    assert!(token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()), "{token}");
    assert_eq!(s.env_for(None).iter().find(|(k, _)| k == ENV_OP).unwrap().1, "0");
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_token_and_unknown_op_are_denied() {
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Fetch, None, true);
    assert_eq!(ask(&s, "wrong", op.id, "Password: ").await, 1);
    assert_eq!(ask(&s, &s.token[..31], op.id, "Password: ").await, 1, "a prefix isn't the token");
    assert_eq!(ask(&s, &s.token, 999, "Password: ").await, 1);
    assert_eq!(ask(&s, &s.token, 0, "Password: ").await, 1, "a command outside any op never prompts");
    assert!(rx.try_recv().is_err(), "none of them reached the UI");
}

#[tokio::test(flavor = "multi_thread")]
async fn background_op_is_denied_without_prompt() {
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Fetch, Some(1), false);
    assert_eq!(ask(&s, &s.token, op.id, "Username for 'https://h': ").await, 1);
    assert!(op.auth_denied());
    assert!(rx.try_recv().is_err(), "a background op never emits authWaiting");
}

/// ssh starting a remote agent through a jump host: the inner ssh doesn't get the command's
/// `StrictHostKeyChecking=yes`, and asks about the jump host's key through askpass. Refused, never shown: the connect's
/// op refuses host keys. A passphrase for the same op still comes to the prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_key_question_is_refused_for_a_connect() {
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Clone, None, true);
    op.refuse_host_keys();
    let question = "The authenticity of host 'jump.example.test (192.0.2.7)' can't be established.\n\
                    ED25519 key fingerprint is SHA256:0000000000000000000000000000000000000000000.\n\
                    Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
    assert_eq!(ask(&s, &s.token, op.id, question).await, 1);
    assert!(op.auth_denied());
    assert!(rx.try_recv().is_err(), "it never reached the UI");
    assert!(is_host_key_question("Accept updated hostkeys? (yes/no): "));
    assert!(!is_host_key_question("Enter passphrase for key '/home/ada/.ssh/id_ed25519': "));
    let s2 = s.clone();
    tokio::spawn(async move {
        if let Ok(AppEvent::AuthWaiting { prompt, .. }) = rx.recv().await {
            s2.answer(prompt, Some("p".into())).unwrap();
        }
    });
    assert_eq!(ask(&s, &s.token, op.id, "Enter passphrase for key '/home/ada/.ssh/id_ed25519': ").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn interactive_prompt_round_trip() {
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Clone, None, true);
    let s2 = s.clone();
    let answering = tokio::spawn(async move {
        let AppEvent::AuthWaiting { prompt, text, secret, op: op_id, .. } = rx.recv().await.unwrap() else {
            panic!("expected authWaiting")
        };
        assert_eq!(text, "Password for 'https://***@h': ", "the prompt's userinfo is redacted");
        assert!(secret);
        s2.answer(prompt, Some("s3cret".into())).unwrap();
        assert_eq!(rx.recv().await.unwrap(), AppEvent::AuthResolved { prompt });
        op_id
    });
    let (path, token, op_id) = (s.socket_path().to_path_buf(), s.token.clone(), op.id);
    let (code, out) = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        let code = client(&path, &token, op_id, "Password for 'https://ada@h': ", &mut out);
        (code, out)
    })
    .await
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(out, b"s3cret\n");
    assert_eq!(answering.await.unwrap(), op.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_prompt_exits_1() {
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Clone, None, true);
    let s2 = s.clone();
    tokio::spawn(async move {
        if let Ok(AppEvent::AuthWaiting { prompt, .. }) = rx.recv().await {
            s2.answer(prompt, None).unwrap();
        }
    });
    assert_eq!(ask(&s, &s.token, op.id, "Password: ").await, 1);
    assert!(op.prompt_cancelled(), "the op knows the user cancelled, so it reports cancelled");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_the_op_cancels_its_prompt() {
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Fetch, Some(2), true);
    let ops2 = ops.clone();
    tokio::spawn(async move {
        if let Ok(AppEvent::AuthWaiting { op, .. }) = rx.recv().await {
            ops2.cancel(op);
        }
    });
    assert_eq!(ask(&s, &s.token, op.id, "Username for 'https://h': ").await, 1);
    assert!(!op.prompt_cancelled(), "the op was cancelled, not its prompt by the user");
    assert!(s.answer(12345, None).is_err(), "unknown prompt ids are rejected");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_hanging_up_resolves_its_prompt() {
    use std::io::Write as _;
    let (_d, s, ops, bus) = server().await;
    let mut rx = bus.subscribe();
    let op = ops.begin(OpKind::Fetch, None, true);
    let req = serde_json::json!({"token": s.token, "op": op.id, "prompt": "Password: "}).to_string();
    let path = s.socket_path().to_path_buf();
    let mut stream = tokio::task::spawn_blocking(move || {
        let mut st = ipc::connect(&path).unwrap();
        st.write_all(format!("{req}\n").as_bytes()).unwrap();
        st
    })
    .await
    .unwrap();
    let AppEvent::AuthWaiting { prompt, .. } = rx.recv().await.unwrap() else { panic!("expected authWaiting") };
    stream.flush().unwrap();
    drop(stream);
    let resolved = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
    assert_eq!(resolved, AppEvent::AuthResolved { prompt });
    assert!(s.answer(prompt, Some("late".into())).is_err(), "the prompt is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_removes_the_socket() {
    let (_d, s, _ops, _bus) = server().await;
    let path = s.socket_path().to_path_buf();
    // (A Windows pipe has no file; looking it up would connect to it.)
    #[cfg(unix)]
    assert!(path.exists());
    s.close();
    #[cfg(unix)]
    assert!(!path.exists());
    let _ = path;
    assert_eq!(ask(&s, &s.token.clone(), 1, "Password: ").await, 1, "nothing answers any more");
}

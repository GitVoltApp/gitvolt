use super::*;
use tokio::sync::mpsc;

fn primary(c: Claim) -> Primary {
    match c {
        Claim::Primary(p) => p,
        other => panic!("expected the first instance, got {other:?}"),
    }
}

/// Serves `p`, collecting every forwarded launch path.
fn collect(p: &Primary) -> mpsc::UnboundedReceiver<Option<String>> {
    let (tx, rx) = mpsc::unbounded_channel();
    p.serve(move |path| {
        let _ = tx.send(path);
    })
    .unwrap();
    rx
}

/// `claim` blocks (it may wait for a starting holder), so tests run it off the runtime.
async fn claim_async(rt: &Path, cfg: &Path, launch: Option<&str>) -> Claim {
    let (rt, cfg, launch) = (rt.to_path_buf(), cfg.to_path_buf(), launch.map(str::to_string));
    tokio::task::spawn_blocking(move || claim(&rt, &cfg, launch.as_deref())).await.unwrap()
}

/// An absolute launch path as the platform spells it (`/x` on Unix, `C:\x` on Windows).
fn abs(p: &str) -> String {
    std::path::absolute(p).unwrap().to_string_lossy().into_owned()
}

async fn recv(rx: &mut mpsc::UnboundedReceiver<Option<String>>) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a forwarded request").expect("channel open")
}

#[tokio::test]
async fn the_first_instance_wins_and_a_second_forwards_its_path() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("config/gitvolt");
    let first = primary(claim_async(rt.path(), &cfg, None).await);
    #[cfg(unix)]
    {
        assert_eq!(crate::platform::fs::mode(&std::fs::metadata(first.socket_path()).unwrap()) & 0o777, 0o600);
    }
    let mut got = collect(&first);
    assert!(matches!(claim_async(rt.path(), &cfg, Some(&abs("/some/repo"))).await, Claim::Forwarded));
    assert_eq!(recv(&mut got).await.as_deref(), Some(abs("/some/repo").as_str()));
    assert!(matches!(claim_async(rt.path(), &cfg, None).await, Claim::Forwarded), "a pathless launch only focuses");
    assert_eq!(recv(&mut got).await, None);
}

#[tokio::test]
async fn a_relative_launch_path_is_made_absolute_by_the_launching_process() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let first = primary(claim_async(rt.path(), &cfg, None).await);
    let mut got = collect(&first);
    assert!(matches!(claim_async(rt.path(), &cfg, Some("rel/repo")).await, Claim::Forwarded));
    let want = std::env::current_dir().unwrap().join("rel/repo");
    // As paths: Windows spells it with `\`.
    assert_eq!(recv(&mut got).await.as_deref().map(Path::new), Some(want.as_path()));
}

/// Not on macOS: its peer credentials (`LOCAL_PEERCRED`) are only readable while the peer is
/// connected, and this one gave up waiting for its ack before the instance served, so the
/// user check refuses it there.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_request_sent_before_the_first_instance_serves_is_answered_once_it_does() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let first = primary(claim_async(rt.path(), &cfg, None).await);
    // The first instance is still starting (no `serve` yet): the request queues in the socket.
    assert!(matches!(claim_async(rt.path(), &cfg, Some(&abs("/early"))).await, Claim::Forwarded));
    let mut got = collect(&first);
    assert_eq!(recv(&mut got).await.as_deref(), Some(abs("/early").as_str()));
}

/// Unix only: a crashed instance's pipe goes with it on Windows; nothing stale is left.
#[cfg(unix)]
#[tokio::test]
async fn a_stale_socket_from_a_crashed_instance_is_taken_over() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let (_, socket) = instance_paths(rt.path(), &cfg);
    // A crash leaves the socket file (nobody listening) and frees the lock.
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    let first = primary(claim_async(rt.path(), &cfg, None).await);
    let mut got = collect(&first);
    assert!(matches!(claim_async(rt.path(), &cfg, Some("/r")).await, Claim::Forwarded));
    assert_eq!(recv(&mut got).await.as_deref(), Some("/r"));
}

#[tokio::test]
async fn a_closed_instance_lets_the_next_launch_take_over() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let first = primary(claim_async(rt.path(), &cfg, None).await);
    let socket = first.socket_path().to_path_buf();
    drop(first);
    assert!(!socket.exists(), "closing removes the socket");
    let _second = primary(claim_async(rt.path(), &cfg, None).await);
}

#[tokio::test]
async fn different_config_dirs_dont_collide() {
    let rt = tempfile::tempdir().unwrap();
    let a = primary(claim_async(rt.path(), &rt.path().join("a/gitvolt"), None).await);
    let b = primary(claim_async(rt.path(), &rt.path().join("b/gitvolt"), None).await);
    assert_ne!(a.socket_path(), b.socket_path());
}

#[test]
fn the_key_is_stable_and_ignores_spelling_differences() {
    let rt = Path::new("/run/user/1");
    let (lock, sock) = instance_paths(rt, Path::new("/home/u/.config/gitvolt"));
    assert_eq!(instance_paths(rt, Path::new("/home/u//.config/gitvolt/")), (lock.clone(), sock.clone()));
    assert_ne!(instance_paths(rt, Path::new("/tmp/x/gitvolt")).1, sock);
    let name = sock.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("gitvolt-instance-") && name.ends_with(".sock") && !name.contains("askpass"), "{name}");
    assert_eq!(lock.file_name().unwrap().to_str().unwrap(), name.replace(".sock", ".lock"));
    #[cfg(unix)]
    assert_eq!(lock.with_extension("sock"), sock);
}

/// Windows paths are case-insensitive: so is the key there.
#[cfg(windows)]
#[test]
fn the_key_ignores_case_on_windows() {
    let rt = Path::new(r"C:\Users\u\AppData\Local\Temp\gitvolt-u");
    assert_eq!(
        instance_paths(rt, Path::new(r"C:\Users\U\AppData\Roaming\gitvolt")),
        instance_paths(rt, Path::new(r"c:\users\u\appdata\roaming\GitVolt"))
    );
    assert_eq!(
        instance_paths(rt, Path::new(r"C:\Users\U\AppData\Roaming\gitvolt")),
        instance_paths(rt, Path::new("C:/Users/U/AppData/Roaming/gitvolt/"))
    );
}

#[test]
fn the_env_escape_hatch_turns_the_guard_off() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let never = || -> std::io::Result<PathBuf> { panic!("the runtime dir isn't even looked up") };
    assert!(matches!(guard(Some(OsStr::new("1")), never, &cfg, None), Claim::Unguarded(None)));
    let _first = primary(guard(None, || Ok(rt.path().to_path_buf()), &cfg, None));
    let _also = primary(guard(Some(OsStr::new("0")), || Ok(rt.path().to_path_buf()), &cfg.join("other"), None));
    assert!(
        matches!(guard(Some(OsStr::new("1")), || Ok(rt.path().to_path_buf()), &cfg, None), Claim::Unguarded(None)),
        "runs alongside the first"
    );
    assert!(matches!(guard(None, || Err(std::io::Error::other("none")), &cfg, None), Claim::Unguarded(Some(_))));
}

#[test]
fn a_holder_that_never_answers_leaves_the_launch_unguarded() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let (lock_path, _) = instance_paths(rt.path(), &cfg);
    let held = open_lock(&lock_path).unwrap();
    held.try_lock().unwrap();
    // Lock held, no socket at all: after its patience the launch runs on its own.
    assert!(matches!(claim_within(rt.path(), &cfg, None, Duration::from_millis(200)), Claim::Unguarded(Some(_))));
}

/// Unix only: a named pipe can't be deleted from under its server.
#[cfg(unix)]
#[tokio::test]
async fn a_serving_instance_whose_socket_was_deleted_leaves_later_launches_unguarded() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let first = primary(claim_async(rt.path(), &cfg, None).await);
    let _got = collect(&first);
    std::fs::remove_file(first.socket_path()).unwrap(); // a tmp cleaner, a manual rm
    let (rtp, cfgp) = (rt.path().to_path_buf(), cfg.clone());
    let later =
        tokio::task::spawn_blocking(move || claim_within(&rtp, &cfgp, None, Duration::from_millis(200))).await.unwrap();
    assert!(matches!(later, Claim::Unguarded(Some(_))), "{later:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_first_launches_make_exactly_one_instance() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let launches: Vec<_> = (0..8)
        .map(|i| {
            let (rt, cfg, barrier) = (rt.path().to_path_buf(), cfg.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                claim(&rt, &cfg, Some(&format!("/r{i}")))
            })
        })
        .collect();
    // Every claim has returned (the forwarders after their ack wait) before any is dropped,
    // so the one first instance holds the lock throughout.
    let claims: Vec<Claim> = launches.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(claims.iter().filter(|c| matches!(c, Claim::Primary(_))).count(), 1, "{claims:?}");
    assert_eq!(claims.iter().filter(|c| matches!(c, Claim::Forwarded)).count(), 7, "{claims:?}");
    // The forwarded paths are all waiting in the one instance's socket. (Not on macOS: their
    // senders are gone, and so are their peer credentials; see the test above.)
    #[cfg(not(target_os = "macos"))]
    {
        let first = claims.into_iter().find_map(|c| if let Claim::Primary(p) = c { Some(p) } else { None }).unwrap();
        let mut got = collect(&first);
        let mut paths = Vec::new();
        for _ in 0..7 {
            paths.push(recv(&mut got).await.unwrap());
        }
        assert_eq!(paths.len(), 7);
    }
}

#[tokio::test]
async fn a_flag_like_argument_isnt_forwarded_as_a_path() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("cfg");
    let first = primary(claim_async(rt.path(), &cfg, None).await);
    let mut got = collect(&first);
    assert!(matches!(claim_async(rt.path(), &cfg, Some("--foo")).await, Claim::Forwarded));
    assert_eq!(recv(&mut got).await, None, "only focuses");
}

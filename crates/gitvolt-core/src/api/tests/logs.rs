use super::*;

#[tokio::test]
async fn logging_requests_are_harmless_without_a_log_handle() {
    let api = api();
    assert_eq!(api.dispatch(req(serde_json::json!({"method": "logsDir"}))).await.unwrap(), serde_json::Value::Null);
    assert_eq!(
        api.dispatch(req(serde_json::json!({"method": "setDebugLogging", "params": {"debug": true}}))).await.unwrap(),
        serde_json::Value::Null
    );
    let logged = api.dispatch(req(serde_json::json!({"method": "logFrontend", "params": {"level": "error", "message": "boom", "stack": null}}))).await;
    assert_eq!(logged.unwrap(), serde_json::Value::Null);
}

#[tokio::test]
async fn logs_dir_comes_from_the_handle() {
    let dir = tempfile::tempdir().unwrap();
    let (_sub, logging) = crate::logging::build(dir.path(), false, false).unwrap();
    let api = api().with_log_handle(logging.handle.clone());
    let got = api.dispatch(req(serde_json::json!({"method": "logsDir"}))).await.unwrap();
    assert_eq!(got, dir.path().display().to_string());
}

#[tokio::test]
async fn a_panicking_request_becomes_an_error() {
    let err = catch_panics::<_, ()>("graph", async { panic!("boom") }).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Other);
    assert!(err.message.contains("graph") && err.message.contains("boom"), "{}", err.message);
}

#[tokio::test]
async fn a_panic_message_is_redacted_before_it_reaches_the_ui() {
    let token = format!("glpat-{}", "d".repeat(24));
    let err =
        catch_panics::<_, ()>("fetch", async move { panic!("clone https://u:{token}@h.example.com/r.git failed") })
            .await
            .unwrap_err();
    assert!(err.message.contains("h.example.com") && !err.message.contains("glpat-"), "{}", err.message);
}

#[test]
fn variant_names_never_include_parameters() {
    assert_eq!(variant_name(&Request::LogsDir), "LogsDir");
    assert_eq!(variant_name(&Request::OpenRepo { path: "/secret/path".into() }), "OpenRepo");
}

#[test]
fn a_write_failures_paths_are_made_relative() {
    let roots = [PathBuf::from("/w/repo")];
    let git = Path::new("/w/repo/.git");
    let rel = |m: &str| relative_message(m, &roots, Some(git));
    assert_eq!(rel("/w/repo/.git/MERGE_MSG: Permission denied"), ".git/MERGE_MSG: Permission denied");
    assert_eq!(rel("error: '/w/repo/src/a.rs' is in the way"), "error: 'src/a.rs' is in the way");
    assert_eq!(rel("fatal: not a git repository: /w/repo"), "fatal: not a git repository: .");
    assert_eq!(rel("/w/repo2/x stays"), "/w/repo2/x stays", "a whole path only");
    assert_eq!(
        rel("fatal: unable to access 'https://ada:pw@h/x.git/'"),
        "fatal: unable to access 'https://***@h/x.git/'"
    );
    if let Some(home) = dirs::home_dir().filter(|h| h.as_os_str().len() > 1) {
        assert_eq!(rel(&format!("{}/elsewhere/f", home.display())), "~/elsewhere/f");
    }
}

#[test]
fn a_write_requests_scope_is_read_from_its_debug_text() {
    let req: Request = serde_json::from_value(serde_json::json!({"method": "discard", "params": {"repo": 7, "worktree": "/w/a \"b\"", "scope": {"kind": "all"}}})).unwrap();
    assert_eq!(write_scope(&format!("{req:?}")), (Some(7), Some(PathBuf::from("/w/a \"b\""))));
    assert_eq!(wire_method("CherryPick"), "cherryPick");
}

/// A failed write's WARN line: its method, kind and message, and no absolute path.
#[tokio::test]
async fn a_failed_write_is_logged_at_warn() {
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let out = buf.clone();
    let sub = tracing_subscriber::fmt()
        .with_writer(move || out.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let data = tempfile::tempdir().unwrap();
    let r = crate::write::test_support::repo();
    let api = crate::write::test_support::api(data.path());
    let id = crate::write::test_support::open(&api, &r).await;
    let wt = crate::write::test_support::wt(r.path());
    let err = crate::write::test_support::call(
        &api,
        "discard",
        serde_json::json!({"repo": id, "worktree": wt, "scope": {"kind": "paths", "paths": ["nope.txt"]}}),
    )
    .await
    .unwrap_err();
    crate::write::test_support::call(&api, "graph", serde_json::json!({"repo": id})).await.unwrap();
    let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    let line = text.lines().find(|l| l.contains("write failed")).unwrap_or_else(|| panic!("no WARN line in {text}"));
    assert!(
        line.contains("WARN") && line.contains("method=discard") && line.contains(&format!("kind={:?}", err.kind)),
        "{line}"
    );
    assert!(line.contains(&err.message) || line.contains("nope.txt"), "{line}");
    assert!(!text.contains(&wt), "no absolute path: {text}");
    assert_eq!(text.lines().filter(|l| l.contains("write failed")).count(), 1, "reads aren't logged: {text}");
}

#[tokio::test]
async fn diagnostics_reports_versions_and_scrubbed_settings() {
    let text = api()
        .dispatch(req(serde_json::json!({"method": "diagnostics", "params": {"ui": {"userAgent": "Chrome/152.0.7977.83", "settings": {"token": "abc"}}}})))
        .await
        .unwrap();
    let text = text.as_str().unwrap();
    assert!(text.starts_with("GitVolt "));
    assert!(text.contains("Runtime: harness") && text.contains("Chromium: 152.0.7977.83") && text.contains("git: 2."));
    assert!(!text.contains("abc"));
}

#[tokio::test]
async fn open_logs_folder_launches_the_file_manager_on_the_log_dir() {
    let dir = tempfile::tempdir().unwrap();
    let (_sub, logging) = crate::logging::build(dir.path(), false, false).unwrap();
    let (with_log, launches) = with_openers(api());
    let with_log = with_log.with_log_handle(logging.handle.clone());
    assert_eq!(
        with_log.dispatch(req(serde_json::json!({"method": "openLogsFolder"}))).await.unwrap(),
        serde_json::Value::Null
    );
    {
        let launched = launches.lock().unwrap();
        assert_eq!(launched.len(), 1, "{launched:?}");
        assert!(launched[0].args.iter().any(|a| a == dir.path().as_os_str()), "{launched:?}");
    }
    let bare = with_openers(api()).0.dispatch(req(serde_json::json!({"method": "openLogsFolder"}))).await.unwrap_err();
    assert_eq!(bare.kind, GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn launch_repo_and_command_log() {
    let api = api();
    assert_eq!(api.dispatch(req(serde_json::json!({"method": "launchRepo"}))).await.unwrap(), "/launch/path");
    assert!(api.dispatch(req(serde_json::json!({"method": "commandLog"}))).await.unwrap().is_array());
}

/// The request log: each request's method, params, timing, outcome and git commands; the Debug
/// tools' own traffic isn't recorded.
#[tokio::test]
async fn the_request_log_records_each_request() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": r.path()}}))).await.unwrap()
        ["id"]
        .as_u64()
        .unwrap();
    let before = api.command_log().entries().last().map_or(0, |c| c.id);
    api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}))).await.unwrap();
    api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": 99, "limit": null}}))).await.unwrap_err();
    for method in ["commandLog", "requestLog"] {
        api.dispatch(req(serde_json::json!({"method": method}))).await.unwrap();
    }
    api.dispatch(req(
        serde_json::json!({"method": "logFrontend", "params": {"level": "info", "message": "x", "stack": null}}),
    ))
    .await
    .unwrap();

    let wire = api.dispatch(req(serde_json::json!({"method": "requestLog"}))).await.unwrap();
    let log = api.request_log().entries();
    assert_eq!(wire.as_array().map(Vec::len), Some(log.len()));
    assert_eq!(wire[1]["method"], "graph");
    assert!(wire[1]["durationMs"].is_f64() && wire[1]["commands"].is_array() && wire[1]["error"].is_null());
    let methods: Vec<&str> = log.iter().map(|e| e.method.as_str()).collect();
    assert_eq!(methods, ["openRepo", "graph", "graph"], "no log reads, no frontend log lines");
    let (ok, failed) = (&log[1], &log[2]);
    assert_eq!(ok.params, format!("repo={id}"));
    assert!(ok.error.is_none() && ok.duration_ms > 0.0 && ok.started_ms > 0);
    // The graph runs git (status, worktree list): its commands are linked, and they're the
    // command log's.
    let ran: Vec<u64> = api.command_log().entries().iter().map(|c| c.id).filter(|&c| c > before).collect();
    assert!(!ok.commands.is_empty(), "{ok:?}");
    assert!(ok.commands.iter().all(|c| ran.contains(c)), "{ok:?} {ran:?}");
    assert_eq!(failed.error, Some(GbErrorKind::InvalidInput));
    assert!(failed.error_message.as_deref().is_some_and(|m| !m.is_empty()));
    assert!(failed.commands.is_empty());
}

/// Tokens and bodies never reach the request log, even from a request that carries them.
#[tokio::test]
async fn the_request_log_keeps_tokens_and_bodies_out() {
    let api = api();
    let token = format!("glpat-test-{}", "x".repeat(24));
    api.dispatch(req(serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": token}}))).await.unwrap_err();
    api.dispatch(req(serde_json::json!({"method": "commit", "params": {"repo": 99, "worktree": "/w", "summary": "secret summary", "description": "secret body"}}))).await.unwrap_err();
    let text = serde_json::to_string(&api.request_log().entries()).unwrap();
    assert!(!text.contains(&token) && !text.contains("secret summary") && !text.contains("secret body"), "{text}");
    assert!(text.contains("gitlab.example.com") && text.contains("worktree=/w"), "{text}");
}

/// Cost: a timestamp, a summary of the Debug text `dispatch` already formats, a small struct
/// and a lock. Measured here on a no-op request against the same request unrecorded.
#[tokio::test]
async fn the_request_log_costs_next_to_nothing() {
    let api = api();
    const N: u32 = 20_000;
    let t = Instant::now();
    for _ in 0..N {
        api.dispatch(Request::LaunchRepo).await.unwrap();
    }
    let recorded = t.elapsed();
    let t = Instant::now();
    for _ in 0..N {
        api.dispatch(Request::CommandLog).await.unwrap();
    }
    let unrecorded = t.elapsed();
    let graph_debug = format!(
        "{:?}",
        req(serde_json::json!({"method": "graph", "params": {"repo": 3, "limit": 2000, "rescan": true}}))
    );
    let t = Instant::now();
    for _ in 0..N {
        std::hint::black_box(crate::log::params_summary(std::hint::black_box(&graph_debug)));
    }
    let summary = t.elapsed();
    let per = |d: Duration| d.as_secs_f64() * 1e6 / N as f64;
    eprintln!(
        "request log: launchRepo {:.2} µs recorded, commandLog {:.2} µs unrecorded, a graph summary {:.2} µs",
        per(recorded),
        per(unrecorded),
        per(summary)
    );
    assert!(per(summary) < 200.0, "a summary takes {:.1} µs", per(summary));
    assert_eq!(api.request_log().entries().len(), REQUEST_LOG_CAPACITY, "capped");
}

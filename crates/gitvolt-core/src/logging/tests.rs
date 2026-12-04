use super::*;

/// What a release build prints to stderr for a panic is redacted.
#[test]
fn the_release_panic_stderr_line_is_redacted() {
    let token = format!("glpat-{}", "d".repeat(24));
    let line = panic_stderr_line("src/x.rs:1:2", &format!("bad remote https://u:{token}@h/r.git"));
    assert!(line.starts_with("GitVolt panicked at src/x.rs:1:2: "), "{line}");
    assert!(!line.contains(&token), "{line}");
}

fn read_logs(dir: &Path) -> String {
    let mut out = String::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "log") {
            out.push_str(&std::fs::read_to_string(p).unwrap());
        }
    }
    out
}

#[test]
fn writes_info_and_toggles_debug_at_run_time() {
    let dir = tempfile::tempdir().unwrap();
    let (sub, logging) = build(dir.path(), false, false).unwrap();
    tracing::subscriber::with_default(sub, || {
        tracing::info!(target: "gitvolt_core::t", "info-line");
        tracing::debug!(target: "gitvolt_core::t", "debug-hidden");
        logging.handle.set_debug(true).unwrap();
        tracing::debug!(target: "gitvolt_core::t", "debug-shown");
        tracing::debug!(target: "gix::t", "dependency-debug");
        tracing::warn!(target: "gix::t", "dependency-warn");
    });
    let Logging { guard, .. } = logging;
    drop(guard); // flushes the non-blocking writer
    let text = read_logs(dir.path());
    assert!(text.contains("info-line"));
    assert!(!text.contains("debug-hidden"));
    assert!(text.contains("debug-shown"));
    assert!(!text.contains("dependency-debug"), "dependencies stay at warn");
    assert!(text.contains("dependency-warn"));
    assert!(!text.contains("\u{1b}["), "no ANSI colors in files");
}

#[test]
fn names_files_by_day_and_keeps_seven() {
    let dir = tempfile::tempdir().unwrap();
    for d in 1..=9 {
        std::fs::write(dir.path().join(format!("gitvolt.2020-01-0{d}.log")), "old\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15)); // distinct creation times
    }
    std::fs::write(dir.path().join("unrelated.txt"), "keep me").unwrap();
    let (_sub, logging) = build(dir.path(), false, false).unwrap();
    drop(logging);
    let mut logs: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".log"))
        .collect();
    logs.sort();
    assert_eq!(logs.len(), KEEP_FILES, "{logs:?}");
    assert!(!logs.contains(&"gitvolt.2020-01-01.log".to_string()), "oldest pruned first: {logs:?}");
    assert!(
        logs.iter().any(|n| n.starts_with("gitvolt.20") && !n.starts_with("gitvolt.2020")),
        "today's file exists: {logs:?}"
    );
    assert!(dir.path().join("unrelated.txt").exists());
}

#[test]
fn frontend_log_is_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let (sub, logging) = build(dir.path(), false, false).unwrap();
    let token = format!("glpat-{}", "a".repeat(24));
    tracing::subscriber::with_default(sub, || {
        log_frontend(
            FrontendLevel::Error,
            &format!("fetch https://me:{token}@gitlab.example.com/x.git failed"),
            Some("at f (app.js:1)"),
        );
    });
    let Logging { guard, .. } = logging;
    drop(guard);
    let text = read_logs(dir.path());
    assert!(text.contains("gitvolt::frontend"));
    assert!(text.contains("https://***@gitlab.example.com/x.git"));
    assert!(!text.contains(&token));
    assert!(text.contains("at f (app.js:1)"));
}

#[test]
fn backend_lines_are_redacted_too() {
    let dir = tempfile::tempdir().unwrap();
    let (sub, logging) = build(dir.path(), false, false).unwrap();
    let token = format!("glpat-{}", "b".repeat(24));
    tracing::subscriber::with_default(sub, || {
        tracing::warn!(target: "gitvolt_core::t", "remote https://u:{token}@h.example.com/r.git");
    });
    let Logging { guard, .. } = logging;
    drop(guard);
    let text = read_logs(dir.path());
    assert!(text.contains("h.example.com") && !text.contains(&token), "{text}");
}

#[test]
fn dir_is_private_and_files_roll_by_size_under_a_total_cap() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("gitvolt.2020-01-01.log"), "old").unwrap(); // 0644 before startup
    let mut w = RollingFile::new(&logs, 100, 250).unwrap();
    for _ in 0..20 {
        w.write_all(&[b'x'; 60]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Modes on Unix only (Windows: private by the profile's ACL).
    let mode = |p: &Path| crate::platform::fs::mode(&std::fs::metadata(p).unwrap()) & 0o777;
    if cfg!(unix) {
        assert_eq!(mode(&logs), 0o700);
    }
    let mut total = 0;
    for e in std::fs::read_dir(&logs).unwrap() {
        let e = e.unwrap();
        if cfg!(unix) {
            assert_eq!(mode(&e.path()), 0o600, "{:?}", e.path());
        }
        assert!(e.metadata().unwrap().len() <= 100);
        total += e.metadata().unwrap().len();
    }
    assert!(total <= 250 + 100, "bounded: {total}");
    assert!(!logs.join("gitvolt.2020-01-01.log").exists());
}

#[test]
fn today_is_a_plausible_date() {
    let d = today();
    assert!(d.starts_with("20") && d.len() == 10, "{d}");
}

#[test]
fn the_panic_hook_logs_redacted_and_chains_to_the_previous_hook() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let (sub, logging) = build(dir.path(), false, false).unwrap();
    let chained = Arc::new(AtomicBool::new(false));
    let flag = chained.clone();
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |_| flag.store(true, Ordering::SeqCst)));
    install_panic_hook();
    let token = format!("glpat-{}", "c".repeat(24));
    tracing::subscriber::with_default(sub, || {
        let _ = std::panic::catch_unwind(|| panic!("failed for https://u:{token}@h.example.com/r.git"));
    });
    drop(std::panic::take_hook());
    std::panic::set_hook(original);
    assert!(chained.load(Ordering::SeqCst), "previous hook ran");
    let Logging { guard, .. } = logging;
    drop(guard);
    let text = read_logs(dir.path());
    assert!(text.contains("panic:") && text.contains("h.example.com") && !text.contains(&token), "{text}");
}

#[test]
fn default_dir_is_under_the_cache_dir() {
    assert_eq!(default_log_dir(), crate::paths::cache_dir().join("logs"));
    assert!(default_log_dir().ends_with(std::path::Path::new(crate::paths::APP_DIR).join("logs")));
}

#[test]
fn a_crash_is_read_once_redacted_and_its_file_goes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(CRASH_FILE_NAME);
    write_crash(
        &file,
        "src/diff.rs:12:3",
        "end byte index 31 is not a char boundary; token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
    );
    let crash = take_crash(dir.path()).expect("the crash");
    assert_eq!(crash.location, "src/diff.rs:12:3");
    assert!(crash.message.starts_with("end byte index 31"));
    assert!(!crash.message.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"), "redacted as the log is");
    assert!(!file.exists());
    assert_eq!(take_crash(dir.path()), None, "said once");
}

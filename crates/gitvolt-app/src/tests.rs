use super::*;
use gitvolt_core::openers::LaunchCommand;
#[cfg(unix)]
use std::ffi::OsString;

/// The `api` command's replies: JSON as the JSON text the page parses, bytes untouched.
#[test]
fn ipc_replies_are_json_or_raw_bytes() {
    use tauri::ipc::{InvokeResponseBody, IpcResponse};
    let body = |r: Reply| ipc_reply(r).body().unwrap();
    match body(Reply::Json(serde_json::json!({"size": 4, "raw": true}))) {
        InvokeResponseBody::Json(text) => assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            serde_json::json!({"size": 4, "raw": true})
        ),
        InvokeResponseBody::Raw(_) => panic!("JSON sent as bytes"),
    }
    let png = b"\x89PNG\r\n\x1a\n\0\xff".to_vec();
    match body(Reply::Bytes(png.clone())) {
        InvokeResponseBody::Raw(bytes) => assert_eq!(bytes, png),
        InvokeResponseBody::Json(text) => panic!("bytes sent as JSON: {text}"),
    }
}

/// The order: an askpass invocation exits with the client's code and never reaches the
/// instance check; a forwarding launch exits 0; unguarded (the escape hatch, or no guard
/// possible) runs; the first instance runs guarded.
#[test]
fn askpass_comes_before_the_instance_check_and_a_forwarded_launch_exits_0() {
    let claimed = std::cell::Cell::new(false);
    let claim = || {
        claimed.set(true);
        Claim::Forwarded
    };
    assert_eq!(startup(|| Some(1), claim).err(), Some(1));
    assert!(!claimed.get(), "askpass mode never takes the instance check");
    assert_eq!(startup(|| None, claim).err(), Some(0));
    assert!(claimed.get());
    assert!(matches!(startup(|| None, || Claim::Unguarded(None)), Ok(Claim::Unguarded(None))));
    assert!(matches!(
        startup(|| None, || Claim::Unguarded(Some("no runtime dir".into()))),
        Ok(Claim::Unguarded(Some(_)))
    ));
    let rt = std::env::temp_dir().join(format!("gitvolt-app-instance-{}", std::process::id()));
    std::fs::create_dir_all(&rt).unwrap();
    let first = startup(|| None, || instance::claim(&rt, &rt.join("cfg"), None));
    assert!(matches!(first, Ok(Claim::Primary(_))));
    drop(first);
    let _ = std::fs::remove_dir_all(&rt);
}

/// The embedded Chromium makes no requests to Google services of its own: what an idle run
/// sent (secure time, the Translate ranker, preconnects) is off, it resolves no host name but
/// `localhost` (which stops the spelling dictionary, account sign-in and AI Mode checks), and
/// component updates, background networking and Safe Browsing are off. The webview only
/// loads the app's own bundle.
#[test]
fn chromium_requests_to_google_services_are_off() {
    let cef = format!("{:?}", cef_runtime());
    for switch in [
        "\"--disable-component-update\", None",
        "\"--disable-background-networking\", None",
        "\"--host-resolver-rules\", Some(\"MAP * ~NOTFOUND, EXCLUDE localhost\")",
    ] {
        assert!(cef.contains(switch), "{switch} in {cef}");
    }
    for pref in ["(\"safebrowsing.enabled\", Bool(false))", "(\"net.network_prediction_options\", Number(2))"] {
        assert!(cef.contains(pref), "{pref} in {cef}");
    }
    for feature in ["NetworkTimeServiceQuerying", "TranslateRankerQuery", "TranslateRankerEnforcement"] {
        assert!(cef.contains(&format!("\"{feature}\"")), "{feature} in {cef}");
    }
}

/// No spare renderer is kept warm for a navigation the one window never makes.
#[test]
fn chromium_keeps_no_spare_renderer() {
    let cef = format!("{:?}", cef_runtime());
    assert!(cef.contains("\"SpareRendererForSitePerProcess\""), "{cef}");
}

/// The Chromium cache folder loses, at every start, the data nothing reads.
#[test]
fn stale_chromium_data_is_removed() {
    let cef = format!("{:?}", cef_runtime());
    assert!(cef.contains("remove_stale_data: true"), "{cef}");
}

/// A debug build opens the DevTools protocol only on a valid port named by
/// `GITVOLT_DEV_CDP_PORT`; without it, the runtime keeps the server refused.
#[test]
fn the_dev_cdp_port_needs_a_valid_port() {
    use std::ffi::OsStr;
    assert_eq!(dev_cdp_port(Some(OsStr::new("9333"))), Some(9333));
    assert_eq!(dev_cdp_port(Some(OsStr::new(" 9333\n"))), Some(9333));
    for bad in ["", "80", "0", "65536", "port", "-1"] {
        assert_eq!(dev_cdp_port(Some(OsStr::new(bad))), None, "{bad:?}");
    }
    assert_eq!(dev_cdp_port(None), None);
    let cef = format!("{:?}", cef_runtime());
    if std::env::var_os(DEV_CDP_PORT).is_none() {
        assert!(cef.contains("remote_debugging: Disabled"), "{cef}");
    }
}

/// Spell check works offline: the bundled en-US dictionary goes where Chromium looks for it
/// (the runtime copies it before CEF starts), en-US is the language checked, and Chromium's
/// "enhanced" spell check, which sends the text to Google, stays off.
#[test]
fn spell_check_uses_the_bundled_english_dictionary() {
    let cef = format!("{:?}", cef_runtime());
    let ours = Path::new(env!("CARGO_MANIFEST_DIR")).join("dictionaries").join(DICTIONARY);
    assert!(cef.contains(&format!("bundled_dictionaries: [{:?}]", ours)), "{ours:?} in {cef}");
    for pref in [
        "(\"spellcheck.dictionaries\", Array [String(\"en-US\")])",
        "(\"browser.enable_spellchecking\", Bool(true))",
        "(\"spellcheck.use_spelling_service\", Bool(false))",
    ] {
        assert!(cef.contains(pref), "{pref} in {cef}");
    }
}

/// The file Chromium 154 asks for (`spellcheck_common.cc`: en-US is version 10-2), in its
/// `.bdic` format.
#[test]
fn the_bundled_dictionary_is_chromiums_en_us_bdic() {
    assert_eq!(DICTIONARY, "en-US-10-2.bdic");
    let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("dictionaries").join(DICTIONARY)).unwrap();
    assert_eq!(&bytes[..4], b"BDic");
}

/// The packages put it in `dictionaries/` beside the binary (tauri.conf.json); a debug build
/// falls back to this crate's copy, so `just dev` checks spelling too.
#[test]
fn the_dictionary_beside_the_binary_comes_first() {
    let dir = std::env::temp_dir().join(format!("gitvolt-app-dictionary-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dictionaries")).unwrap();
    let ours = Path::new(env!("CARGO_MANIFEST_DIR")).join("dictionaries").join(DICTIONARY);
    assert_eq!(bundled_dictionary(Some(&dir)), Some(ours.clone()), "none beside it: this crate's copy");
    assert_eq!(bundled_dictionary(None), Some(ours));
    std::fs::write(dir.join("dictionaries").join(DICTIONARY), b"BDic").unwrap();
    assert_eq!(bundled_dictionary(Some(&dir)), Some(dir.join("dictionaries").join(DICTIONARY)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The packages' files are beside the binary, except in a macOS bundle (`Contents/MacOS`),
/// whose files are in `Contents/Resources`.
#[test]
fn the_resources_are_beside_the_binary_or_in_the_bundles_resources() {
    let exe = Path::new("/x/GitVolt.app/Contents/MacOS/GitVolt");
    let want =
        if cfg!(target_os = "macos") { "/x/GitVolt.app/Contents/Resources" } else { "/x/GitVolt.app/Contents/MacOS" };
    assert_eq!(resources_dir(exe), Some(PathBuf::from(want)));
}

/// What Finder or `open -a` hands over: only existing folders, by `file:` URL.
#[test]
fn only_folders_handed_over_by_file_url_open() {
    let dir = std::env::temp_dir().join(format!("gitvolt-app-opened-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.txt");
    std::fs::write(&file, "x").unwrap();
    let url = |p: &Path| tauri::Url::from_file_path(p).unwrap();
    let folder: tauri::Url = format!("{}/", url(&dir)).parse().unwrap();
    let urls = [
        folder,
        url(&file),
        url(&dir.join("gone")),
        "https://example.com/repo".parse().unwrap(),
        "gitvolt://open".parse().unwrap(),
    ];
    let got = opened_folders(&urls);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, [dir]);
    assert!(opened_folders(&[]).is_empty());
}

/// Regression: `OpenUrl` must go through `child_env`, the same hook an opener launch
/// uses — not bypass it via `tauri_plugin_opener::open_url`, which left the browser with the
/// app's own `GDK_BACKEND=x11`/`IBUS_ENABLE_SYNC_MODE`. `build_api` prefers
/// `system_url_opener` (routed through the hook) over that fallback whenever `xdg-open` is on
/// `PATH`, so a fake one here proves the wiring end to end through `Api::dispatch`.
#[cfg(target_os = "linux")] // xdg-open, as a `#!/bin/sh` fake
#[tokio::test]
async fn open_url_goes_through_the_child_env_hook() {
    let dir = std::env::temp_dir().join(format!("gitvolt-app-openurl-{}", std::process::id()));
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let out = bin.join("out");
    std::fs::write(
        bin.join("xdg-open"),
        format!("#!/bin/sh\nprintf '%s|%s' \"$1\" \"${{GDK_BACKEND-unset}}\" > '{}'\n", out.display()),
    )
    .unwrap();
    gitvolt_core::platform::fs::set_mode(bin.join("xdg-open"), 0o755).unwrap();

    let session = desktop::EnvSnapshot::capture(|k| (k == "GDK_BACKEND").then(|| OsString::from("wayland")));
    let hook: ChildEnvHook = Arc::new(move |c: &mut std::process::Command| {
        // What the app's own process has, which a child inherits unless the hook resets it.
        c.env("GDK_BACKEND", "x11").env("IBUS_ENABLE_SYNC_MODE", "1");
        session.apply(c);
    });

    let real_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![bin.clone()];
    paths.extend(std::env::split_paths(&real_path));
    let with_fake_xdg_open = std::env::join_paths(paths).unwrap();
    // SAFETY: single-threaded at this point in the test (no other test in this binary reads
    // or spawns a PATH-relative child concurrently); restored immediately below, before
    // `dispatch` runs anything.
    unsafe { std::env::set_var("PATH", &with_fake_xdg_open) };
    let api = build_api(GitCli::new(Arc::new(CommandLog::new(10))), None, hook, QuitSlot::default());
    unsafe { std::env::set_var("PATH", &real_path) };

    api.dispatch(Request::OpenUrl { url: "https://example.com/x".into() }).await.unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut got = String::new();
    while std::time::Instant::now() < deadline {
        got = std::fs::read_to_string(&out).unwrap_or_default();
        if got.contains('|') {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, "https://example.com/x|wayland", "the URL and the session's own GDK_BACKEND, not the app's x11");
}

/// A real launch through "Open in…"'s launcher runs with the hook's environment: here the
/// session's `GDK_BACKEND=wayland` back and the app's `IBUS_ENABLE_SYNC_MODE` gone, as
/// `desktop::restore_child_env` does after `desktop::init`.
#[cfg(unix)] // /bin/sh as the launched program
#[test]
fn an_opener_launch_gets_the_sessions_own_environment_back() {
    let session = desktop::EnvSnapshot::capture(|k| (k == "GDK_BACKEND").then(|| OsString::from("wayland")));
    let hook: ChildEnvHook = Arc::new(move |c: &mut std::process::Command| {
        // What the app's own process has, which a child inherits unless the hook resets it.
        c.env("GDK_BACKEND", "x11").env("IBUS_ENABLE_SYNC_MODE", "1");
        session.apply(c);
    });
    let dir = std::env::temp_dir().join(format!("gitvolt-app-launch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("env");
    let script =
        format!("printf '%s|%s' \"${{GDK_BACKEND-unset}}\" \"${{IBUS_ENABLE_SYNC_MODE-unset}}\" > '{}'", out.display());
    launcher(hook, None)(&LaunchCommand { program: "/bin/sh".into(), args: vec!["-c".into(), script.into()] }).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut got = String::new();
    while std::time::Instant::now() < deadline {
        got = std::fs::read_to_string(&out).unwrap_or_default();
        if got.contains('|') {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, "wayland|unset");
}

/// With a captured login-shell environment, an editor starts from it (the app's
/// own variables are gone), and the hook still runs last (the session's `GDK_BACKEND`).
#[cfg(unix)] // /bin/sh as the launched program
#[tokio::test]
async fn an_opener_launch_starts_from_the_login_shells_environment() {
    let session = desktop::EnvSnapshot::capture(|k| (k == "GDK_BACKEND").then(|| OsString::from("wayland")));
    let hook: ChildEnvHook = Arc::new(move |c: &mut std::process::Command| session.apply(c));
    let shell = ShellEnv::fixed(vec![
        ("GB_FROM_LOGIN".into(), "yes".into()),
        ("GDK_BACKEND".into(), "x11".into()),
        ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
    ]);
    // What an Api does before an editor launch: wait for the capture.
    assert!(shell.get().await.is_some());
    let dir = std::env::temp_dir().join(format!("gitvolt-app-login-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("env");
    let script = format!(
        "printf '%s|%s|%s' \"${{GB_FROM_LOGIN-unset}}\" \"${{GDK_BACKEND-unset}}\" \"${{CARGO_PKG_NAME-unset}}\" > '{}'",
        out.display()
    );
    launcher(hook, Some(shell))(&LaunchCommand { program: "/bin/sh".into(), args: vec!["-c".into(), script.into()] })
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut got = String::new();
    while std::time::Instant::now() < deadline {
        got = std::fs::read_to_string(&out).unwrap_or_default();
        if got.matches('|').count() == 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&dir);
    // CARGO_PKG_NAME is in this test's own environment (cargo sets it), not the login shell's.
    assert_eq!(got, "yes|wayland|unset");
}

//! A tab on a fictional repository through the built agent, over its stdin and stdout: what `open_remote_tab` does
//! through `ssh host gitvolt-agent --stdio`, on a local pipe (`crates/gitvolt-agent/tests/pipe.rs` tests the agent's
//! side of it).

use super::*;
use crate::app::GitVolt;
use crate::write::testing::Fixture;
use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use std::path::PathBuf;
use std::time::Duration;

/// The agent, built for this test build's profile: only the agent's own tests get it built for them
/// (`CARGO_BIN_EXE_*`), so it's built here, once per test process (a no-op when it's up to date).
pub(crate) fn agent_binary() -> PathBuf {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let exe = std::env::current_exe().expect("the test binary");
            // Under `target/<profile>/`, how deep depending on cargo's layout (`deps/`, or 1.100's
            // `build/<package>/<hash>/out/`): the profile's folder is the one with cargo's lock in it.
            let profile_dir =
                exe.ancestors().find(|a| a.join(".cargo-lock").exists()).expect("target/<profile>").to_path_buf();
            let target = profile_dir.parent().expect("target").to_path_buf();
            let profile = match profile_dir.file_name().and_then(|n| n.to_str()) {
                Some("debug") | None => "dev".to_string(),
                Some(p) => p.to_string(),
            };
            let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let status = std::process::Command::new(cargo)
                .args(["build", "-q", "-p", "gitvolt-agent", "--profile", &profile, "--target-dir"])
                .arg(&target)
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .status()
                .expect("cargo runs");
            assert!(status.success(), "cargo build -p gitvolt-agent");
            profile_dir.join("gitvolt-agent")
        })
        .clone()
}

/// The agent's command, its folder private as the bootstrap makes it, git without the user's config.
fn agent(root: &std::path::Path) -> tokio::process::Command {
    use std::os::unix::fs::PermissionsExt;
    let root = root.join("agent");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = tokio::process::Command::new(agent_binary());
    cmd.args(["--stdio", "--no-login-shell", "--root"])
        .arg(&root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    cmd
}

fn summaries(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Vec<String> {
    window
        .read_with(cx, |v, _| {
            let g = v.tabs[v.active].graph.as_ref();
            g.map_or(Vec::new(), |g| g.rows.iter().map(|r| r.summary.to_string()).collect())
        })
        .unwrap()
}

fn wait<T>(rt: &tokio::runtime::Runtime, f: impl std::future::Future<Output = T>) -> T {
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(60), f).await.expect("in time") })
}

/// A remote tab opens a fictional repository through the agent and shows its graph; a commit's files and a diff come
/// through it, a preview past the limit only when asked; it stages and commits there, and the next graph is the agent's
/// delta; the agent's watcher reaches the tab in the app's ids; the forge here reads the repository's remotes through it;
/// and what needs its files on this machine says why it can't, while the local tab beside it is as it was.
#[gpui::test]
fn a_remote_tab_reads_writes_and_hears_its_agent(cx: &mut TestAppContext) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    let f = rt.block_on(Fixture::new());
    f.git(&["remote", "add", "origin", "https://forge.example.test/group/shop.git"]);
    let path = f.path.to_string_lossy().into_owned();
    let root = f.root.clone();
    let connect = spawn_connector(move || agent(&root));
    window.update(&mut cx, |v, _, cx| v.open_remote_tab("devbox".into(), connect, path.clone(), cx)).unwrap();
    cx.run_until_parked();

    let (id, remote, worktree) = window
        .read_with(&cx, |v, _| {
            let t = &v.tabs[v.active];
            (t.id, t.remote.as_ref().map(|r| r.to_string()), t.worktree.clone())
        })
        .unwrap();
    assert_eq!((id, remote.as_deref()), (REMOTE_REPOS, Some("devbox")));
    let rows = summaries(&window, &mut cx);
    assert!(rows.iter().any(|s| s == "Second") && rows.iter().any(|s| s == "Base"), "{rows:?}");

    // A commit's files, through the commit panel's reads.
    let second = rows.iter().position(|s| s == "Second").unwrap();
    window.update(&mut cx, |v, _, cx| v.select(second, cx)).unwrap();
    cx.run_until_parked();
    let file = window
        .read_with(&cx, |v, _| {
            let files = v.tabs[v.active].files.as_ref().expect("the commit's files");
            files.changed.iter().find(|c| c.path.as_ref() == "b.txt").cloned()
        })
        .unwrap()
        .expect("b.txt changed in Second");

    // Its diff, and a big image's preview held until asked.
    let api = window.read_with(&cx, |v, _| v.api.clone()).unwrap();
    let side = |v: &Value| serde_json::from_value(v.clone()).unwrap();
    let diff = wait(
        &rt,
        crate::diff::read_contents(&api, id, "b.txt".into(), side(&file.old), side(&file.new), false, None, false),
    )
    .unwrap();
    assert_eq!(diff.v["new"]["text"], "b\nb2\n");
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(600 * 1024, 0);
    std::fs::write(f.path.join("big.png"), &png).unwrap();
    // The watcher keeps the WIP lists: the new file is in them once it has seen it.
    let big = wait(&rt, async {
        loop {
            let wip = gitvolt_core::diff::DiffSpec::Wip { worktree: worktree.clone(), staged: false };
            let list = api.dispatch(Request::FileList { repo: id, spec: wip }).await.unwrap();
            if let Some(f) = list["files"].as_array().unwrap().iter().find(|f| f["path"] == "big.png") {
                return f.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let read = |load| {
        crate::diff::read_contents(&api, id, "big.png".into(), side(&big["old"]), side(&big["new"]), false, None, load)
    };
    let held = wait(&rt, read(false)).unwrap();
    assert_eq!((held.held, held.new.is_none()), (Some(png.len() as u64), true), "past 500 KB: held");
    assert_eq!(crate::diff::view::held_label(png.len() as u64), "Load (600.0 KB)");
    assert_eq!(wait(&rt, read(true)).unwrap().new.map(|b| b.len()), Some(png.len()), "Load: the bytes");

    // Stage and commit through the agent, as the UI's writes send them; the next graph is the agent's delta.
    for body in [
        json!({"method": "stage", "params": {"repo": id, "worktree": worktree, "paths": ["big.png"]}}),
        json!({"method": "commit", "params": {"repo": id, "worktree": worktree, "summary": "Remote commit"}}),
    ] {
        wait(&rt, api.dispatch(crate::write::request_of(body).unwrap())).unwrap();
    }
    assert_eq!(f.git(&["log", "-1", "--format=%s"]), "Remote commit");
    let held_before = window.read_with(&cx, |v, _| v.tabs[v.active].held_graph.as_ref().map(|h| h.0)).unwrap();
    window.update(&mut cx, |v, _, cx| v.reload(id, cx)).unwrap();
    cx.run_until_parked();
    assert!(summaries(&window, &mut cx).iter().any(|s| s == "Remote commit"));
    let held_after = window.read_with(&cx, |v, _| v.tabs[v.active].held_graph.as_ref().map(|h| h.0)).unwrap();
    assert!(held_after > held_before, "a newer version: {held_before:?} → {held_after:?}");

    // The agent's watcher, in the app's id. A change before the watch began goes unseen: one more each second.
    let mut events = api.remote_events();
    let changed = wait(&rt, async {
        let mut n = 0;
        loop {
            f.write(&format!("notes-{n}.txt"), "a note\n");
            n += 1;
            let next = tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    match events.recv().await {
                        Ok(e @ AppEvent::RepoChanged { .. }) => return e,
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(e) => panic!("{e}"),
                    }
                }
            });
            if let Ok(e) = next.await {
                return e;
            }
        }
    });
    assert!(matches!(changed, AppEvent::RepoChanged { repo, .. } if repo == id), "{changed:?}");

    // The forge here, on the remote repository's remotes: none of its projects until agreed to on that machine.
    let projects = wait(&rt, api.dispatch(Request::ForgeRepoProjects { repo: id, refresh: false })).unwrap();
    assert_eq!(
        (projects["remotes"][0]["remote"].as_str(), projects["remotes"][0]["path"].as_str()),
        (Some("origin"), None)
    );
    let store = api.local.store();
    let mut profile = store.with_profile(Clone::clone);
    let project = gitvolt_core::api::forge_project_key("forge.example.test", "group/shop");
    profile.remote_forge_projects.insert("devbox".into(), vec![project]);
    store.save_profile(profile).unwrap();
    let projects = wait(&rt, api.dispatch(Request::ForgeRepoProjects { repo: id, refresh: false })).unwrap();
    assert_eq!(
        (projects["remotes"][0]["remote"].as_str(), projects["remotes"][0]["path"].as_str()),
        (Some("origin"), Some("group/shop"))
    );

    // What needs the files here says why not; the local tab is as it was.
    window
        .update(&mut cx, |v, _, cx| {
            assert_eq!(v.not_here(id), Some(crate::open_in::NOT_HERE));
            assert_eq!(v.not_here(1), None, "the local tab");
            v.list_openers(id, cx);
            let tab = v.tabs.iter().find(|t| t.id == id).unwrap();
            assert_eq!(tab.open_in.error.as_deref(), Some(crate::open_in::NOT_HERE));
            let row = crate::open_in::openers_status("open.loading", tab.open_in.error.as_deref());
            let crate::ui::menu::MenuRow::Action(a) = &row else { panic!() };
            assert_eq!(a.disabled.as_deref(), Some(crate::open_in::NOT_HERE));
            let weak = cx.weak_entity();
            let open = v.repo_open_rows(&weak);
            let folder = open.iter().find_map(|r| match r {
                crate::ui::menu::MenuRow::Action(a) if a.id.as_ref() == "repoMenu.openFolder" => Some(a),
                _ => None,
            });
            assert_eq!(folder.and_then(|a| a.disabled.as_deref()), Some(crate::open_in::NOT_HERE));
        })
        .unwrap();
}

//! The bootstrap starting the built agent (`gitvolt_remote::bootstrap`) through a local `sh`, as
//! `ssh <host> sh -c '…'` would on a remote: the upload, the hello, a repository opened through it,
//! the agent kept or removed when the connection ends. `tests/container.rs` does the same through
//! real sshd and `docker exec`.
#![cfg(unix)]

use gitvolt_core::testing::{TestRepo, fixtures, isolated_git_env};
use gitvolt_core::updates::agent::{AgentFormat, AgentTarget};
use gitvolt_remote::bootstrap::{AgentFolder, BootOptions, LocalAgent, Transport, start};
use gitvolt_remote::{AgentSettings, refuse_calls};
use serde_json::json;
use std::path::Path;

ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn isolate_from_the_host_git_config() {
        // SAFETY: before `main`, so on the only thread.
        unsafe { gitvolt_core::testing::isolate_this_process() }
    }
}

/// `env sh -c '<script>'`: a "remote" that is this machine, with the tests' git isolation and a
/// home of its own (the agent captures its login shell's environment, as on a remote).
fn local(home: &Path) -> Transport {
    let mut args: Vec<String> =
        isolated_git_env().iter().map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy())).collect();
    args.push(format!("HOME={}", home.display()));
    args.push("SHELL=/bin/sh".into());
    Transport::Command { program: "env".into(), args }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bootstrap_uploads_and_starts_the_agent_then_keeps_or_removes_it() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let agent = LocalAgent::open(Path::new(env!("CARGO_BIN_EXE_gitvolt-agent"))).unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("agents");
    let options = |keep| BootOptions { folder: AgentFolder::Named(folder.to_str().unwrap().into()), keep };
    let transport = local(home.path());
    let target = agent.target();

    let remote = start(&transport, &options(true), &agent, AgentSettings::default(), refuse_calls()).await.unwrap();
    assert_eq!(remote.booted.sent, Some((target, AgentFormat::Raw)));
    assert_eq!(remote.client.hello().facts.folder.as_deref(), folder.to_str());
    assert_eq!(AgentTarget::parse(&remote.client.hello().facts.arch), Some(target));
    let opened = remote.client.dispatch(&json!({"method": "openRepo", "params": {"path": r.path()}})).await.unwrap();
    let repo = opened["id"].as_u64().unwrap();
    let graph = json!({"method": "graph", "params": {"repo": repo, "limit": 100, "since": 0}});
    let graph = remote.client.dispatch(&graph).await.unwrap();
    assert!(graph["graph"]["rows"].as_array().unwrap().len() >= 6, "{graph}");
    remote.client.close();
    let mut child = remote.child;
    assert!(child.wait().await.unwrap().success());
    let dirs = || {
        std::fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("agent-"))
            .collect::<Vec<_>>()
    };
    assert_eq!(dirs().len(), 1, "kept");

    // Kept: no upload. Not kept: removed once the agent ends.
    let remote = start(&transport, &options(false), &agent, AgentSettings::default(), refuse_calls()).await.unwrap();
    assert_eq!(remote.booted.sent, None);
    remote.client.close();
    let mut child = remote.child;
    assert!(child.wait().await.unwrap().success());
    assert!(dirs().is_empty(), "removed on exit: {:?}", dirs());
    assert!(folder.join("data").is_dir(), "the folder's data stays");
}

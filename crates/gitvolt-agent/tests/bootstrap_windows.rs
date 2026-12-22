//! The bootstrap starting the built agent on a Windows machine: the line ssh would hand its sshd, run here by each shell
//! an sshd there may have as its default, in the arguments Win32-OpenSSH gives it (`tests/bootstrap.rs` is the Linux
//! one's). The agent's folder is one of the test's own, never the user's.
#![cfg(windows)]

use futures_util::future::BoxFuture;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::testing::{TestRepo, fixtures, isolated_git_env};
use gitvolt_core::updates::agent::{AgentFile, AgentFormat, AgentTarget};
use gitvolt_remote::bootstrap::{
    AgentFolder, AgentSource, BootCommand, BootError, BootOptions, LocalAgent, Remote, Transport, command_for,
    start_command,
};
use gitvolt_remote::{AgentSettings, refuse_calls};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn isolate_from_the_host_git_config() {
        // SAFETY: before `main`, so on the only thread.
        unsafe { gitvolt_core::testing::isolate_this_process() }
    }
}

const WAIT: Duration = Duration::from_secs(60);

/// The agent tested: the one built for the tests, or the one `GITVOLT_TEST_AGENT` names (agent-release.yml's, before it's
/// packed).
fn program() -> PathBuf {
    let named = std::env::var_os("GITVOLT_TEST_AGENT").filter(|p| !p.is_empty());
    named.map_or_else(|| env!("CARGO_BIN_EXE_gitvolt-agent").into(), PathBuf::from)
}

fn agent() -> LocalAgent {
    LocalAgent::open(&program()).unwrap()
}

#[derive(Clone, Debug)]
enum Shell {
    /// `cmd /c "<line>"`, unescaped: OpenSSH for Windows' own default.
    Cmd,
    /// `<shell> -c <line>`, escaped as an argument.
    Other(PathBuf),
}

/// cmd and Windows PowerShell; PowerShell 7 and Git for Windows' bash when they're here.
fn shells() -> Vec<Shell> {
    let found = |name: &str| {
        let out = std::process::Command::new("where").arg(name).output().ok()?;
        String::from_utf8_lossy(&out.stdout).lines().next().map(PathBuf::from).filter(|p| p.is_file())
    };
    let mut all = vec![Shell::Cmd, Shell::Other("powershell.exe".into())];
    all.extend(found("pwsh.exe").map(Shell::Other));
    let git = found("git.exe").unwrap_or_default();
    all.extend(git.ancestors().map(|p| p.join("bin").join("bash.exe")).find(|p| p.is_file()).map(Shell::Other));
    all
}

/// The machine: this one, its agent's folder under a temp one, which only this user, the system and the administrators
/// are let into (the system's temp folder may let others, and hands that down).
struct Machine {
    home: tempfile::TempDir,
}

impl Machine {
    fn new() -> Machine {
        let home = tempfile::tempdir().unwrap();
        let whoami = std::process::Command::new("whoami").output().unwrap();
        let user = format!("{}:(OI)(CI)F", String::from_utf8_lossy(&whoami.stdout).trim());
        icacls(home.path(), &["/inheritance:r", "/grant:r", &user, "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"]);
        Machine { home }
    }

    fn folder(&self) -> PathBuf {
        self.home.path().join("agents")
    }

    /// What `ssh` would run there, by `shell`.
    fn command(&self, shell: &Shell, source: &dyn AgentSource, keep: bool, session: Option<&str>) -> BootCommand {
        let folder = AgentFolder::Named(self.folder().to_str().unwrap().into());
        let options = BootOptions { folder, keep };
        let mut boot = command_for(&Transport::ssh("devbox").unwrap(), &options, source, session).unwrap();
        let line = boot.cmd.as_std().get_args().last().unwrap().to_str().unwrap().to_string();
        boot.cmd = match shell {
            Shell::Cmd => {
                let mut c = Command::new("cmd.exe");
                c.raw_arg(format!("/c \"{line}\""));
                c
            }
            Shell::Other(program) => {
                let mut c = Command::new(program);
                c.arg("-c").arg(line);
                c
            }
        };
        boot.cmd.envs(isolated_git_env());
        boot
    }

    async fn start(&self, source: &dyn AgentSource, keep: bool, session: Option<&str>) -> Result<Remote, BootError> {
        self.start_in(&Shell::Cmd, source, keep, session).await
    }

    async fn start_in(
        &self,
        shell: &Shell,
        source: &dyn AgentSource,
        keep: bool,
        session: Option<&str>,
    ) -> Result<Remote, BootError> {
        let cmd = self.command(shell, source, keep, session);
        let started = start_command(cmd, source, AgentSettings::default(), refuse_calls());
        tokio::time::timeout(WAIT, started).await.unwrap_or_else(|_| panic!("{shell:?}: never started"))
    }

    fn agents(&self) -> Vec<PathBuf> {
        let named = |p: &PathBuf| p.file_name().unwrap().to_str().unwrap().starts_with("agent-");
        std::fs::read_dir(self.folder()).unwrap().map(|e| e.unwrap().path()).filter(named).collect()
    }
}

async fn end(remote: Remote) {
    remote.client.close();
    let mut child = remote.child;
    assert!(tokio::time::timeout(WAIT, child.wait()).await.expect("it ends").unwrap().success());
}

fn icacls(path: &Path, args: &[&str]) {
    let out = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// A local agent, but as asked: its version, its bytes' format, its digest.
struct Other {
    agent: LocalAgent,
    version: Option<&'static str>,
    file: Option<AgentFile>,
}

impl AgentSource for Other {
    fn version(&self) -> Option<String> {
        self.version.map(str::to_string)
    }
    fn key(&self, target: AgentTarget) -> Option<String> {
        self.agent.key(target)
    }
    fn file<'a>(&'a self, target: AgentTarget, f: &'a [AgentFormat]) -> BoxFuture<'a, Result<AgentFile, GbError>> {
        match &self.file {
            Some(file) => Box::pin(async move { Ok(file.clone()) }),
            None => self.agent.file(target, f),
        }
    }
}

/// From each shell an sshd there may start: the upload, the hello, a repository's graph through it; kept, the next start
/// sends nothing; not kept, it's gone once the connection ends, the folder's data staying.
#[tokio::test(flavor = "multi_thread")]
async fn each_shell_uploads_and_starts_the_agent_then_keeps_or_removes_it() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let agent = agent();
    for shell in shells() {
        let m = Machine::new();
        let remote = m.start_in(&shell, &agent, true, None).await.unwrap_or_else(|e| panic!("{shell:?}: {e:?}"));
        assert_eq!(remote.booted.sent, Some((agent.target(), AgentFormat::Raw)), "{shell:?}");
        let facts = &remote.client.hello().facts;
        assert_eq!((facts.os.as_str(), facts.folder.as_deref()), ("windows", m.folder().to_str()));
        let open = json!({"method": "openRepo", "params": {"path": r.path()}});
        let repo = remote.client.dispatch(&open).await.unwrap()["id"].as_u64().unwrap();
        let graph = json!({"method": "graph", "params": {"repo": repo, "limit": 100, "since": 0}});
        let graph = remote.client.dispatch(&graph).await.unwrap();
        assert!(graph["graph"]["rows"].as_array().unwrap().len() >= 6, "{graph}");
        end(remote).await;
        assert_eq!(m.agents().len(), 1, "{shell:?}: kept");

        let remote = m.start_in(&shell, &agent, false, None).await.unwrap();
        assert_eq!(remote.booted.sent, None, "{shell:?}: already there");
        end(remote).await;
        assert!(m.agents().is_empty(), "{shell:?}: removed: {:?}", m.agents());
        assert!(m.folder().join("data").is_dir(), "{shell:?}: the folder's data stays");
    }
}

/// The release's format: gzip, unpacked there.
#[tokio::test(flavor = "multi_thread")]
async fn a_gzipped_agent_is_unpacked_and_a_damaged_one_refused() {
    let m = Machine::new();
    let gz = m.home.path().join("agent.gz");
    let mut to = flate2::write::GzEncoder::new(std::fs::File::create(&gz).unwrap(), flate2::Compression::fast());
    std::io::copy(&mut std::fs::File::open(program()).unwrap(), &mut to).unwrap();
    to.finish().unwrap();
    let mut file = AgentFile {
        target: agent().target(),
        format: AgentFormat::Gzip,
        size: std::fs::metadata(&gz).unwrap().len(),
        sha256: gitvolt_core::updates::release::sha256_file(&gz).unwrap(),
        path: gz,
    };
    let source = |file: &AgentFile| Other { agent: agent(), version: None, file: Some(file.clone()) };
    let good = file.sha256.clone();
    file.sha256 = "0".repeat(64);
    let e = m.start(&source(&file), true, None).await.err().unwrap();
    assert_eq!(e, BootError::Upload { message: "it arrived damaged (SHA-256)".into() });
    assert!(m.agents().is_empty(), "nothing is left: {:?}", m.agents());

    file.sha256 = good;
    let remote = m.start(&source(&file), true, None).await.unwrap();
    assert_eq!(remote.booted.sent, Some((agent().target(), AgentFormat::Gzip)));
    end(remote).await;
}

/// The folder is this user's alone, or refused and left as it is: one another account may read, a junction, one whose
/// parent isn't there. The one the bootstrap makes lets no one else in, whatever its parent hands down.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_isnt_private_is_refused_and_left_alone() {
    let agent = agent();
    let private = |folder: &Path| BootError::NotPrivate { folder: folder.to_str().unwrap().into() };
    let m = Machine::new();
    std::fs::create_dir(m.folder()).unwrap();
    // Everyone, whatever the system's language.
    icacls(&m.folder(), &["/grant", "*S-1-1-0:(OI)(CI)R"]);
    assert_eq!(m.start(&agent, true, None).await.err().unwrap(), private(&m.folder()));
    assert_eq!(std::fs::read_dir(m.folder()).unwrap().count(), 0);

    let m = Machine::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let mut junction = std::process::Command::new("cmd");
    junction.args(["/c", "mklink", "/J"]).arg(m.folder()).arg(elsewhere.path());
    assert!(junction.output().unwrap().status.success());
    assert_eq!(m.start(&agent, true, None).await.err().unwrap(), private(&m.folder()));
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);

    let missing = Machine::new();
    std::fs::remove_dir(missing.home.path()).unwrap();
    assert!(matches!(missing.start(&agent, true, None).await.err().unwrap(), BootError::NoFolder { .. }));

    let m = Machine::new();
    icacls(m.home.path(), &["/grant", "*S-1-1-0:(OI)(CI)(RX,WD,AD)"]);
    end(m.start(&agent, true, None).await.unwrap()).await;
    let acl = std::process::Command::new("icacls").arg(m.folder()).output().unwrap();
    let acl = String::from_utf8_lossy(&acl.stdout).into_owned();
    assert!(!acl.contains("(I)") && acl.matches(":(").count() == 3, "the user, the system, the administrators: {acl}");
    // The agent checks for itself too.
    icacls(&m.folder(), &["/grant", "*S-1-1-0:(OI)(CI)R"]);
    let out = std::process::Command::new(program())
        .args(["--stdio", "--root"])
        .arg(m.folder())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("isn't this user's private folder"), "{out:?}");
}

/// The agent's own subfolder is held to the same: one there already that another account may write to, or a junction, is
/// refused before anything goes into it. So is a folder named where another account may replace it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agents_folder_others_may_change_is_refused() {
    let agent = agent();
    let m = Machine::new();
    end(m.start(&agent, true, None).await.unwrap()).await;
    let own = m.agents().remove(0);
    icacls(&own, &["/grant", "*S-1-1-0:(OI)(CI)M"]);
    let private = |folder: &Path| BootError::NotPrivate { folder: folder.to_str().unwrap().into() };
    assert_eq!(m.start(&agent, true, None).await.err().unwrap(), private(&own));
    assert!(own.join("gitvolt-agent.exe").is_file(), "left as it is");

    std::fs::remove_dir_all(&own).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("theirs.txt"), b"").unwrap();
    let mut junction = std::process::Command::new("cmd");
    junction.args(["/c", "mklink", "/J"]).arg(&own).arg(elsewhere.path());
    assert!(junction.output().unwrap().status.success());
    assert_eq!(m.start(&agent, true, None).await.err().unwrap(), private(&own));
    let left: Vec<_> = std::fs::read_dir(elsewhere.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["theirs.txt"]);

    let m = Machine::new();
    icacls(m.home.path(), &["/grant", "*S-1-1-0:(DC)"]);
    let e = m.start(&agent, true, None).await.err().unwrap();
    assert_eq!(e, BootError::OpenParent { folder: m.home.path().to_str().unwrap().into() });
    assert!(!m.folder().exists());
}

/// While the agent runs, no one takes its folder from under it: not even asking to (`DELETE`) is allowed.
#[tokio::test(flavor = "multi_thread")]
async fn the_folder_of_a_running_agent_stays_where_it_is() {
    use std::os::windows::fs::OpenOptionsExt;
    // DELETE; FILE_FLAG_BACKUP_SEMANTICS and FILE_FLAG_OPEN_REPARSE_POINT; ERROR_SHARING_VIOLATION.
    let ask = |p: &Path| std::fs::File::options().access_mode(0x10000).custom_flags(0x0220_0000).open(p);
    let (m, agent) = (Machine::new(), agent());
    let remote = m.start(&agent, true, None).await.unwrap();
    assert_eq!(ask(&m.folder()).unwrap_err().raw_os_error(), Some(32));
    assert!(std::fs::rename(m.folder(), m.home.path().join("moved")).is_err());
    end(remote).await;
    ask(&m.folder()).unwrap();
}

/// An agent that answers with another version, or a program that isn't one: what it said, and nothing left.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_doesnt_start_says_why() {
    let m = Machine::new();
    let source = Other { agent: agent(), version: Some("9.9.9"), file: None };
    match m.start(&source, true, None).await.err().unwrap() {
        BootError::NoStart { output } => assert!(output.starts_with("gitvolt-agent 0."), "{output}"),
        other => panic!("{other:?}"),
    }
    assert!(m.agents().is_empty(), "{:?}", m.agents());

    let broken = m.home.path().join("broken.exe");
    std::fs::write(&broken, b"not a program").unwrap();
    let file = AgentFile {
        target: agent().target(),
        format: AgentFormat::Raw,
        size: 13,
        sha256: gitvolt_core::updates::release::sha256_file(&broken).unwrap(),
        path: broken,
    };
    let e = m.start(&Other { agent: agent(), version: None, file: Some(file) }, true, None).await.err().unwrap();
    assert!(matches!(e, BootError::NoStart { .. }), "{e:?}");
    assert!(m.agents().is_empty(), "{:?}", m.agents());
}

/// Two connections share the agent's folder: the first to end leaves it to the other, the last removes it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_another_connection_runs_isnt_removed() {
    let (m, agent) = (Machine::new(), agent());
    let first = m.start(&agent, false, None).await.unwrap();
    let second = m.start(&agent, false, None).await.unwrap();
    end(first).await;
    assert_eq!(m.agents().len(), 1, "the second still runs from it");
    let info = second.client.dispatch(&json!({"method": "commandLog"})).await;
    assert!(info.is_ok(), "{info:?}");
    end(second).await;
    assert!(m.agents().is_empty(), "{:?}", m.agents());
}

/// A link that dropped without the machine noticing: the connection's next agent stops the one still running, and only
/// that one.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_agent_of_the_session_stops_the_old_one() {
    let (m, agent) = (Machine::new(), agent());
    let old = m.start(&agent, true, Some("ab12")).await.unwrap();
    let other = m.start(&agent, true, Some("cd34")).await.unwrap();
    let new = m.start(&agent, true, Some("ab12")).await.unwrap();
    let gone = tokio::time::timeout(WAIT, old.client.disconnected()).await.expect("the old one ended");
    assert_eq!(gone.kind, GbErrorKind::Network);
    let mut child = old.child;
    assert!(tokio::time::timeout(WAIT, child.wait()).await.unwrap().unwrap().success(), "as a closed stdin ends it");
    for c in [&new.client, &other.client] {
        assert!(c.dispatch(&json!({"method": "commandLog"})).await.is_ok());
    }
    end(new).await;
    end(other).await;
}

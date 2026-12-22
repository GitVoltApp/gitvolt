//! Starting the agent on a remote (docs/decisions/remote-agent.md, "Starting the agent"): one
//! connection through the system's own `ssh` (or `docker exec -i`, `podman exec -i`) runs a short
//! POSIX `sh` script ([`script`], `bootstrap.sh`), which checks the platform and the agent's
//! folder, asks for the agent if this version isn't there, and then runs it in its place: the
//! connection's stdin and stdout become the pipe [`AgentClient`] speaks.
//!
//! - [`Transport`]: the command (`ssh <host> sh -c '<script>'`). GitVolt has no SSH code: ssh's
//!   config, agent, `known_hosts`, jump hosts and ControlMaster work as in a terminal.
//! - [`AgentSource`]: where the agent comes from. The release's download
//!   ([`AgentDownloads`], checked against the SHA-256 this build carries), or a local build for
//!   development ([`LocalAgent`], `GITVOLT_AGENT_BINARY`).
//! - [`start`]: the bootstrap, then the client. Each failure of the decision's table is a
//!   [`BootError`] of its own, for the UI to word or to offer the fallback folder (`NoExec`).

use crate::client::{AgentClient, CallHandler, KeptStderr, keep_stderr, stderr_tail};
use crate::proto::AgentSettings;
use futures_util::future::BoxFuture;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::updates::agent::{AgentArch, AgentDownloads, AgentFile, AgentFormat, KEY_LEN};
use gitvolt_core::updates::release::sha256_file;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const SCRIPT: &str = include_str!("bootstrap.sh");
/// Each of the bootstrap's lines starts with it; anything else before READY is a login script's noise.
const MARK: &str = "GITVOLT-BOOT ";
/// A line of the bootstrap's at most, and the noise before it.
const LINE: u64 = 4096;
const NOISE: usize = 64 * 1024;
/// Once the remote end closed without a word: how long its exit status may take.
const EXIT_WAIT: Duration = Duration::from_secs(5);
/// A development build's agent: a `gitvolt-agent` built for the remote, sent as it is.
pub const LOCAL_AGENT_VAR: &str = "GITVOLT_AGENT_BINARY";

/// Remotes are Linux for now: what a Windows path in the form, and a Windows host at the end of ssh, are told.
pub const WINDOWS_HOST: &str = "Windows machines aren't supported as remotes yet: the remote must be Linux";

/// How the app reaches the remote: the bootstrap and then the agent run at the end of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// `ssh [-p <port>] <options> -- <destination> "sh -c '<script>'"`.
    Ssh { destination: String, port: Option<u16>, options: Vec<String> },
    /// `docker exec -i [-u <user>] <container> sh -c <script>`.
    Docker { container: String, user: Option<String> },
    /// `podman exec -i [-u <user>] <container> sh -c <script>`.
    Podman { container: String, user: Option<String> },
    /// `<program> <args…> sh -c <script>`: tests, and later transports (`wsl.exe -d <distro> --exec`).
    Command { program: PathBuf, args: Vec<String> },
}

impl Transport {
    /// An SSH host as the remote form takes it: an ssh-config alias or host name, `user@host`,
    /// `user@host:port`, `[v6 address]:port`.
    pub fn ssh(target: &str) -> Result<Transport, BootError> {
        let bad = || BootError::Invalid { message: format!("\"{target}\" isn't an SSH host ([user@]host[:port])") };
        let t = target.trim();
        if t.is_empty() || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(bad());
        }
        let (user, rest) = match t.rsplit_once('@') {
            Some((u, r)) => (Some(u), r),
            None => (None, t),
        };
        let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(bad);
        let (host, port) = match rest.strip_prefix('[') {
            Some(inner) => {
                let (h, after) = inner.split_once(']').ok_or_else(bad)?;
                match after {
                    "" => (h, None),
                    p => (h, Some(port(p.strip_prefix(':').ok_or_else(bad)?)?)),
                }
            }
            None => match rest.rsplit_once(':') {
                // A bare IPv6 address has more than one.
                Some((h, p)) if !h.contains(':') => (h, Some(port(p)?)),
                _ => (rest, None),
            },
        };
        let dashed = |s: &str| s.is_empty() || s.starts_with('-');
        // A host name, an ssh-config alias or an IP address; nothing a shell or ssh's own `%` tokens read (a user's
        // `ProxyCommand … %h` runs it through a shell: CVE-2023-51385).
        let named = |s: &str, more: &[u8]| {
            s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b) || more.contains(&b))
        };
        let v6 = |s: &str| s.contains(':') && s.bytes().all(|b| b.is_ascii_hexdigit() || b":.".contains(&b));
        if dashed(host)
            || user.is_some_and(dashed)
            || !(named(host, b"+") || v6(host))
            || !user.is_none_or(|u| named(u, b"+@"))
        {
            return Err(bad());
        }
        let destination = match user {
            Some(u) => format!("{u}@{host}"),
            None => host.to_string(),
        };
        Ok(Transport::Ssh { destination, port, options: Vec::new() })
    }

    pub fn docker(container: &str, user: Option<&str>) -> Result<Transport, BootError> {
        let (container, user) = container_and_user(container, user)?;
        Ok(Transport::Docker { container, user })
    }

    pub fn podman(container: &str, user: Option<&str>) -> Result<Transport, BootError> {
        let (container, user) = container_and_user(container, user)?;
        Ok(Transport::Podman { container, user })
    }

    /// The host or container, for messages and the log.
    pub fn label(&self) -> String {
        match self {
            Transport::Ssh { destination, port: Some(p), .. } => format!("{destination}:{p}"),
            Transport::Ssh { destination, .. } => destination.clone(),
            Transport::Docker { container, .. } | Transport::Podman { container, .. } => container.clone(),
            Transport::Command { program, .. } => program.display().to_string(),
        }
    }

    /// What tells one machine from another, for the connections the app shares between its tabs and what it remembers
    /// per machine: the transport, the user, the host or container, the port. `label` is only for showing.
    pub fn key(&self) -> String {
        match self {
            Transport::Ssh { destination, port: Some(p), .. } => format!("ssh://{destination}:{p}"),
            Transport::Ssh { destination, .. } => format!("ssh://{destination}"),
            Transport::Docker { container, user } | Transport::Podman { container, user } => {
                let scheme = if matches!(self, Transport::Docker { .. }) { "docker" } else { "podman" };
                match user {
                    Some(u) => format!("{scheme}://{u}@{container}"),
                    None => format!("{scheme}://{container}"),
                }
            }
            Transport::Command { program, args } => format!("command://{} {}", program.display(), args.join(" ")),
        }
    }

    /// The command that runs `script` (from [`script`]) there, its stdin and stdout the pipe, without a console
    /// window of its own (Windows). The caller adds what the environment needs (askpass for ssh's prompts).
    pub fn command(&self, script: &str) -> Command {
        let mut cmd = match self {
            Transport::Ssh { destination, port, options } => {
                let mut c = Command::new("ssh");
                // No terminal: the connection is a byte pipe. A link that died says so in a minute.
                c.args(["-T", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4"]);
                c.args(options);
                if let Some(p) = port {
                    c.arg("-p").arg(p.to_string());
                }
                // A host whose key ssh doesn't know (or that changed) fails rather than asks: see `BootError::HostKey`.
                // After the caller's options, so a test's own choice wins (ssh keeps an option's first value).
                c.args(["-o", "StrictHostKeyChecking=yes"]);
                // ssh hands the remote login shell one line: the script has no single quote in it.
                c.arg("--").arg(destination).arg(format!("sh -c '{script}'"));
                c
            }
            Transport::Docker { container, user } | Transport::Podman { container, user } => {
                let program = if matches!(self, Transport::Docker { .. }) { "docker" } else { "podman" };
                let mut c = Command::new(program);
                c.args(["exec", "-i"]);
                if let Some(u) = user {
                    c.args(["-u", u]);
                }
                c.arg(container).args(["sh", "-c", script]);
                c
            }
            Transport::Command { program, args } => {
                let mut c = Command::new(program);
                c.args(args).args(["sh", "-c", script]);
                c
            }
        };
        gitvolt_core::platform::process::no_window(cmd.as_std_mut());
        cmd
    }
}

fn container_and_user(container: &str, user: Option<&str>) -> Result<(String, Option<String>), BootError> {
    let fine = |s: &str| {
        !s.is_empty() && !s.starts_with('-') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-:/@".contains(&b))
    };
    if !fine(container) {
        return Err(BootError::Invalid { message: format!("\"{container}\" isn't a container name or id") });
    }
    let user = user.map(str::trim).filter(|u| !u.is_empty());
    if let Some(u) = user.filter(|u| !fine(u)) {
        return Err(BootError::Invalid { message: format!("\"{u}\" isn't a user name or id") });
    }
    Ok((container.to_string(), user.map(str::to_string)))
}

/// Where the agent lives on the remote: the user's choice (Settings), or the fallback they agreed
/// to when the temp folder is `noexec`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AgentFolder {
    /// `/tmp/gitvolt-<uid>`: kept across logouts until a reboot.
    #[default]
    Tmp,
    /// `$XDG_RUNTIME_DIR/gitvolt` (`/tmp/gitvolt-<uid>` without one): in memory, cleared at logout.
    Runtime,
    /// `~/.cache/gitvolt-agent`: only with the user's OK, when the temp folder is `noexec`.
    Cache,
    /// An absolute path the user named.
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOptions {
    pub folder: AgentFolder,
    /// Keep the agent after the connection ends: the next connect skips the upload.
    pub keep: bool,
}

impl Default for BootOptions {
    fn default() -> Self {
        Self { folder: AgentFolder::Tmp, keep: true }
    }
}

/// The bootstrap as the one line `sh -c` runs: the app's values, then `bootstrap.sh` with its
/// comments out and its lines joined. `version`: what the agent's `--version` must answer (`None`:
/// any, for a local build); `keys`: each architecture's folder key, for those the app has an
/// agent for.
pub fn script(version: Option<&str>, keys: &[(AgentArch, String)], options: &BootOptions) -> Result<String, BootError> {
    script_for(version, keys, options, None)
}

/// [`script`] for the connection `session` names (hex digits, the same each time it reconnects): an agent of that
/// session still running there (a link that dropped without the remote noticing) is stopped by the new one.
pub fn script_for(
    version: Option<&str>,
    keys: &[(AgentArch, String)],
    options: &BootOptions,
    session: Option<&str>,
) -> Result<String, BootError> {
    let invalid = |message: String| Err(BootError::Invalid { message });
    let session = session.unwrap_or("");
    if !session.bytes().all(|b| b.is_ascii_hexdigit()) || session.len() > 32 {
        return invalid(format!("\"{session}\" isn't a session"));
    }
    let version = version.unwrap_or("");
    if !version.bytes().all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b)) {
        return invalid(format!("\"{version}\" isn't an agent version"));
    }
    if let Some((_, k)) = keys.iter().find(|(_, k)| k.is_empty() || !k.bytes().all(|b| b.is_ascii_hexdigit())) {
        return invalid(format!("\"{k}\" isn't an agent key"));
    }
    let key = |arch| keys.iter().find(|(a, _)| *a == arch).map_or("", |(_, k)| k.as_str());
    let folder = match &options.folder {
        AgentFolder::Tmp => "tmp",
        AgentFolder::Runtime => "runtime",
        AgentFolder::Cache => "cache",
        AgentFolder::Named(p) => {
            let fine = p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/@+- ".contains(&b));
            if !p.starts_with('/') || !fine || p.trim_end_matches('/').is_empty() {
                return invalid(format!(
                    "\"{p}\" can't be the agent's folder: an absolute path of letters, digits, spaces and ._/@+-"
                ));
            }
            p.trim_end_matches('/')
        }
    };
    let values = format!(
        "V=\"{version}\"; KX=\"{}\"; KA=\"{}\"; W=\"{folder}\"; KEEP={}; SID=\"{session}\";",
        key(AgentArch::X86_64),
        key(AgentArch::Aarch64),
        u8::from(options.keep)
    );
    let body = SCRIPT.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect::<Vec<_>>();
    Ok(format!("{values} {}", body.join(" ")))
}

/// Where the agent comes from.
pub trait AgentSource: Send + Sync {
    /// What its `--version` must answer; `None`: any (a local build, keyed by its digest).
    fn version(&self) -> Option<String>;
    /// Its folder key on the remote for `arch`; `None` when there's no agent for `arch` here.
    fn key(&self, arch: AgentArch) -> Option<String>;
    /// Why there's none for `arch`.
    fn missing(&self, arch: AgentArch) -> GbError {
        GbError::new(GbErrorKind::InvalidInput, format!("GitVolt has no remote agent for {} machines", arch.name()))
    }
    /// Whether `file` has the agent for `arch` at hand, or must download it first (progress says which).
    fn cached(&self, _arch: AgentArch, _formats: &[AgentFormat]) -> bool {
        true
    }
    /// The agent for `arch` in one of `formats` (the remote's, best first), ready to send.
    fn file<'a>(&'a self, arch: AgentArch, formats: &'a [AgentFormat]) -> BoxFuture<'a, Result<AgentFile, GbError>>;
}

impl AgentSource for AgentDownloads {
    fn version(&self) -> Option<String> {
        Some(AgentDownloads::version(self).to_string())
    }

    fn key(&self, arch: AgentArch) -> Option<String> {
        AgentDownloads::key(self, arch)
    }

    fn missing(&self, arch: AgentArch) -> GbError {
        AgentDownloads::missing(self, arch)
    }

    fn cached(&self, arch: AgentArch, formats: &[AgentFormat]) -> bool {
        formats.iter().find(|f| **f != AgentFormat::Raw).is_some_and(|f| AgentDownloads::cached(self, arch, *f))
    }

    fn file<'a>(&'a self, arch: AgentArch, formats: &'a [AgentFormat]) -> BoxFuture<'a, Result<AgentFile, GbError>> {
        Box::pin(async move {
            // The release has xz and gzip; the remote lists what it can unpack, best first.
            let Some(format) = formats.iter().copied().find(|f| *f != AgentFormat::Raw) else {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    "The remote has neither xz nor gzip to unpack GitVolt's agent with",
                ));
            };
            self.get(arch, format).await
        })
    }
}

/// A local `gitvolt-agent` (`cargo build -p gitvolt-agent`), sent as it is: for development and
/// tests. Its architecture comes from its ELF header, its key from its digest.
pub struct LocalAgent {
    file: AgentFile,
}

impl LocalAgent {
    pub fn open(path: &Path) -> Result<LocalAgent, GbError> {
        use std::io::Read;
        let io = |e: std::io::Error| GbError::new(GbErrorKind::Io, format!("{}: {e}", path.display()));
        let mut head = [0u8; 20];
        std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).map_err(io)?;
        let arch = elf_arch(&head).ok_or_else(|| {
            GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} isn't a 64-bit Linux program for x86_64 or aarch64", path.display()),
            )
        })?;
        let size = std::fs::metadata(path).map_err(io)?.len();
        let sha256 = sha256_file(path).map_err(io)?;
        Ok(LocalAgent { file: AgentFile { arch, format: AgentFormat::Raw, path: path.to_path_buf(), size, sha256 } })
    }

    /// The agent `GITVOLT_AGENT_BINARY` names, if it's set.
    pub fn from_env() -> Option<Result<LocalAgent, GbError>> {
        std::env::var_os(LOCAL_AGENT_VAR).filter(|p| !p.is_empty()).map(|p| LocalAgent::open(Path::new(&p)))
    }

    pub fn arch(&self) -> AgentArch {
        self.file.arch
    }
}

/// A little-endian 64-bit ELF's machine: 62 is x86_64, 183 aarch64.
fn elf_arch(head: &[u8; 20]) -> Option<AgentArch> {
    if &head[..4] != b"\x7fELF" || head[4] != 2 || head[5] != 1 {
        return None;
    }
    match u16::from_le_bytes([head[18], head[19]]) {
        62 => Some(AgentArch::X86_64),
        183 => Some(AgentArch::Aarch64),
        _ => None,
    }
}

impl AgentSource for LocalAgent {
    fn version(&self) -> Option<String> {
        None
    }

    fn key(&self, arch: AgentArch) -> Option<String> {
        (arch == self.file.arch).then(|| self.file.sha256[..KEY_LEN].to_string())
    }

    fn missing(&self, arch: AgentArch) -> GbError {
        GbError::new(
            GbErrorKind::InvalidInput,
            format!(
                "{} is GitVolt's agent for {}, and the remote is {}",
                self.file.path.display(),
                self.file.arch.name(),
                arch.name()
            ),
        )
    }

    fn file<'a>(&'a self, arch: AgentArch, _: &'a [AgentFormat]) -> BoxFuture<'a, Result<AgentFile, GbError>> {
        let file = (arch == self.file.arch).then(|| self.file.clone()).ok_or_else(|| self.missing(arch));
        Box::pin(async move { file })
    }
}

/// Why the agent didn't start: the decision's failure table, each case its own.
#[derive(Debug, Clone)]
pub enum BootError {
    /// The target or folder can't be used as given.
    Invalid { message: String },
    /// `ssh`, `docker` or `podman` couldn't be run.
    Spawn { program: String, message: String },
    /// ssh itself failed (exit 255: authentication, DNS, refused): its own message.
    Ssh { message: String },
    /// ssh doesn't know the host's key, or it changed: GitVolt never accepts one for the user (the ssh command says
    /// `StrictHostKeyChecking=yes`); a terminal shows the fingerprint and the warnings in full. ssh's own words.
    HostKey { message: String },
    /// No `sh` there (exit 126 or 127 before the bootstrap spoke): a distroless container.
    NoShell { message: String },
    /// A program the bootstrap needs isn't there.
    MissingTool { tool: String },
    /// A Windows host: what its shell said to the bootstrap, or the `uname` of the Unix tools it has.
    Windows { said: String },
    /// Not 64-bit Linux: `uname -sm`'s answer.
    Unsupported { uname: String },
    /// This app has no agent for the remote's architecture.
    NoAgent { arch: String, message: String },
    /// The folder couldn't be made (its parent is missing, or not writable).
    NoFolder { folder: String },
    /// The folder isn't this user's private one (another user made it, a link, not 0700):
    /// refused, never repaired.
    NotPrivate { folder: String },
    /// The folder has an ACL (`ls` shows `drwx------+`): it may let other users in whatever its mode says, and the
    /// remote may have nothing to read it with, so it's refused as one that isn't private.
    HasAcl { folder: String },
    /// The folder doesn't run programs (mounted `noexec`): the UI offers [`AgentFolder::Cache`]
    /// or a folder the user names.
    NoExec { folder: String },
    /// Not enough space in the folder.
    NoSpace { folder: String },
    /// The upload failed or arrived damaged.
    Upload { message: String },
    /// The agent was there but didn't start: what it said.
    NoStart { output: String },
    /// Getting the agent here failed: the download, its checksum, a build without one.
    /// (Boxed, as `Agent`'s: `GbError` alone is as big as clippy's `result_large_err` allows.)
    Source(Box<GbError>),
    /// The agent started, but its pipe failed (the hello, the protocol).
    Agent(Box<GbError>),
    /// The remote ended or answered in a way the bootstrap doesn't: what it said.
    Failed { message: String, stderr: String },
}

/// The agent's size on the remote, with its compressed copy, for the "no space" message.
const NEEDS_MB: u32 = 17;

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootError::Invalid { message } | BootError::Ssh { message } => f.write_str(message),
            BootError::HostKey { .. } => f.write_str(
                "ssh couldn't check this host's key: it isn't in known_hosts yet, or it changed. Connect once with ssh \
                 in a terminal to check and accept it, then try again",
            ),
            BootError::Spawn { program, message } => write!(f, "Couldn't run {program}: {message}"),
            BootError::NoShell { .. } => f.write_str("This container has no shell (sh), which GitVolt's agent needs"),
            BootError::MissingTool { tool } => {
                write!(f, "The remote has no {tool}, which GitVolt needs to start its agent")
            }
            BootError::Windows { .. } => f.write_str(WINDOWS_HOST),
            BootError::Unsupported { uname } => {
                write!(f, "GitVolt's agent runs on 64-bit Linux (x86_64 or arm64); this machine is {uname}")
            }
            BootError::NoAgent { message, .. } => f.write_str(message),
            BootError::NoFolder { folder } => write!(f, "Couldn't make {folder} on the remote"),
            BootError::NotPrivate { folder } => write!(
                f,
                "{folder} on the remote isn't this user's private folder (another user may have made it), so \
                 GitVolt doesn't use it"
            ),
            BootError::HasAcl { folder } => write!(
                f,
                "{folder} on the remote has an ACL, which may let other users in, so GitVolt doesn't use it \
                 (setfacl -b removes it)"
            ),
            BootError::NoExec { folder } => write!(f, "The remote's {folder} doesn't allow running programs"),
            BootError::NoSpace { folder } => write!(f, "Not enough space in {folder} (needs about {NEEDS_MB} MB)"),
            BootError::Upload { message } => write!(f, "Couldn't send GitVolt's agent to the remote: {message}"),
            BootError::NoStart { output } => write!(f, "GitVolt's agent didn't start on the remote: {output}"),
            BootError::Source(e) | BootError::Agent(e) => f.write_str(&e.message),
            BootError::Failed { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for BootError {}

/// `GbError` has no `PartialEq`: alike when everything they say is.
impl PartialEq for BootError {
    fn eq(&self, other: &Self) -> bool {
        format!("{self:?}") == format!("{other:?}")
    }
}

impl From<BootError> for GbError {
    fn from(e: BootError) -> GbError {
        let kind = match &e {
            BootError::Source(e) | BootError::Agent(e) => return *e.clone(),
            BootError::Ssh { .. } | BootError::HostKey { .. } => GbErrorKind::Network,
            BootError::Spawn { .. } => GbErrorKind::NotFound,
            BootError::NoFolder { .. }
            | BootError::NoSpace { .. }
            | BootError::Upload { .. }
            | BootError::NoStart { .. } => GbErrorKind::Io,
            BootError::Failed { .. } => GbErrorKind::Other,
            _ => GbErrorKind::InvalidInput,
        };
        let stderr = match &e {
            BootError::Ssh { message }
            | BootError::HostKey { message }
            | BootError::NoShell { message }
            | BootError::Windows { said: message } => Some(message.clone()),
            BootError::Failed { stderr, .. } => Some(stderr.clone()),
            _ => None,
        };
        let mut out = GbError::new(kind, e.to_string());
        out.stderr = stderr.filter(|s| !s.is_empty());
        out
    }
}

impl BootError {
    fn from_fail(said: &str) -> BootError {
        let (reason, detail) = said.split_once(' ').unwrap_or((said, ""));
        let detail = detail.to_string();
        match reason {
            "tool" => BootError::MissingTool { tool: detail },
            // Git for Windows' sh, MSYS2's or Cygwin's as the login shell.
            "platform" if ["MINGW", "MSYS", "CYGWIN"].iter().any(|s| detail.starts_with(s)) => {
                BootError::Windows { said: detail }
            }
            "platform" => BootError::Unsupported { uname: detail },
            "nofolder" => BootError::NoFolder { folder: detail },
            "folder" => BootError::NotPrivate { folder: detail },
            "acl" => BootError::HasAcl { folder: detail },
            "noexec" => BootError::NoExec { folder: detail },
            "space" => BootError::NoSpace { folder: detail },
            "upload" => BootError::Upload { message: detail },
            "start" => BootError::NoStart { output: detail },
            _ => BootError::Failed { message: format!("The remote's bootstrap failed: {said}"), stderr: String::new() },
        }
    }
}

/// What the bootstrap did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Booted {
    /// What the remote could unpack, when it asked for the agent.
    pub offered: Vec<AgentFormat>,
    /// The agent sent, and how; `None` when this version was already there.
    pub sent: Option<(AgentArch, AgentFormat)>,
    /// What the remote printed that wasn't the bootstrap's (a login script's), in order.
    pub noise: Vec<String>,
}

/// Where a start is, for the UI to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootStep {
    /// ssh (or `docker exec`) connects, and the bootstrap checks the remote.
    Connecting,
    /// This version's agent for the remote's architecture is being downloaded: once per version.
    Downloading { arch: AgentArch },
    /// The agent is being sent over the connection: the first time on that machine, or after an update.
    Uploading { arch: AgentArch, size: u64 },
    /// The agent is there: it starts, and says hello.
    Starting,
}

/// Told each [`BootStep`] as the start reaches it.
pub type Progress = std::sync::Arc<dyn Fn(BootStep) + Send + Sync>;

/// A started agent.
pub struct Remote {
    pub client: AgentClient,
    /// ssh's (or docker's) process: the caller's, to wait for; dropping it ends the connection.
    pub child: Child,
    pub booted: Booted,
}

/// Starts the agent at the end of `transport`: the bootstrap, the upload if this version isn't
/// there, then the hello and the welcome with `settings`.
pub async fn start(
    transport: &Transport,
    options: &BootOptions,
    source: &dyn AgentSource,
    settings: AgentSettings,
    calls: CallHandler,
) -> Result<Remote, BootError> {
    start_command(command(transport, options, source)?, source, settings, calls).await
}

/// The command [`start`] runs: the bootstrap for `source`'s agent with `options`, at the end of `transport`. The
/// caller adds the environment (askpass, for ssh's prompts) and gives it to [`start_command_with`].
pub fn command(transport: &Transport, options: &BootOptions, source: &dyn AgentSource) -> Result<Command, BootError> {
    command_for(transport, options, source, None)
}

/// [`command`] for a connection's `session` ([`script_for`]).
pub fn command_for(
    transport: &Transport,
    options: &BootOptions,
    source: &dyn AgentSource,
    session: Option<&str>,
) -> Result<Command, BootError> {
    let keys = AgentArch::ALL.iter().filter_map(|a| source.key(*a).map(|k| (*a, k))).collect::<Vec<_>>();
    Ok(transport.command(&script_for(source.version().as_deref(), &keys, options, session)?))
}

/// [`start`] over a command already made: `transport.command(&script(…))`, with the caller's
/// environment added.
pub async fn start_command(
    cmd: Command,
    source: &dyn AgentSource,
    settings: AgentSettings,
    calls: CallHandler,
) -> Result<Remote, BootError> {
    start_command_with(cmd, source, settings, calls, std::sync::Arc::new(|_| {})).await
}

/// [`start_command`], telling `progress` each step.
pub async fn start_command_with(
    cmd: Command,
    source: &dyn AgentSource,
    settings: AgentSettings,
    calls: CallHandler,
    progress: Progress,
) -> Result<Remote, BootError> {
    let s = boot(cmd, source, &progress).await?;
    let client = AgentClient::connect_kept(s.reader, s.writer, settings, calls, s.stderr)
        .await
        .map_err(|e| BootError::Agent(Box::new(e)))?;
    Ok(Remote { client, child: s.child, booted: s.booted })
}

/// The bootstrap ran and said READY: what comes next on `reader` is the agent's.
pub(crate) struct Started {
    pub booted: Booted,
    pub reader: BufReader<ChildStdout>,
    pub writer: ChildStdin,
    pub child: Child,
    pub stderr: KeptStderr,
}

type Upload = tokio::task::JoinHandle<std::io::Result<ChildStdin>>;

pub(crate) async fn boot(
    mut cmd: Command,
    source: &dyn AgentSource,
    progress: &Progress,
) -> Result<Started, BootError> {
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    progress(BootStep::Connecting);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| BootError::Spawn { program: program.clone(), message: e.to_string() })?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
        return Err(BootError::Spawn { program, message: "its pipes weren't opened".into() });
    };
    let stderr = keep_stderr(stderr);
    let mut reader = BufReader::new(stdout);
    let mut writer = Some(stdin);
    let mut upload: Option<Upload> = None;
    let mut booted = Booted::default();
    let (mut spoke, mut noise) = (false, 0usize);
    let protocol = |said: &str| BootError::Failed {
        message: format!("The remote's bootstrap said something GitVolt didn't expect: {said}"),
        stderr: String::new(),
    };
    loop {
        let mut line = Vec::new();
        let n = (&mut reader).take(LINE).read_until(b'\n', &mut line).await.map_err(|e| BootError::Failed {
            message: format!("The connection to the remote broke: {e}"),
            stderr: String::new(),
        })?;
        if n == 0 {
            if let Some(job) = upload.take() {
                job.abort();
            }
            return Err(ended(&mut child, &stderr, spoke, &program).await);
        }
        let text = String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string();
        let Some(said) = text.strip_prefix(MARK) else {
            noise += n;
            if noise > NOISE {
                return Err(BootError::Failed {
                    message: "The remote printed too much before GitVolt's bootstrap started".into(),
                    stderr: stderr_tail(&stderr).await,
                });
            }
            let text = gitvolt_core::redact::redact(&text);
            tracing::info!(target: "gitvolt_remote::agent", "{text}");
            booted.noise.push(text);
            continue;
        };
        spoke = true;
        let (word, rest) = said.split_once(' ').unwrap_or((said, ""));
        match word {
            "NEED" => {
                let Some(stdin) = writer.take() else { return Err(protocol(said)) };
                let mut words = rest.split(' ');
                let arch = words.next().and_then(AgentArch::parse).ok_or_else(|| protocol(said))?;
                booted.offered = words.filter_map(AgentFormat::parse).collect();
                if !source.cached(arch, &booted.offered) {
                    progress(BootStep::Downloading { arch });
                }
                let file = source.file(arch, &booted.offered).await.map_err(|e| BootError::Source(Box::new(e)))?;
                if !booted.offered.contains(&file.format) {
                    return Err(BootError::Source(Box::new(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("The remote can't unpack GitVolt's agent ({})", file.format.name()),
                    ))));
                }
                booted.sent = Some((arch, file.format));
                progress(BootStep::Uploading { arch, size: file.size });
                upload = Some(tokio::spawn(send(file, stdin)));
            }
            "READY" => {
                let writer = match (writer.take(), upload.take()) {
                    (Some(w), None) => w,
                    (None, Some(job)) => job
                        .await
                        .map_err(|e| BootError::Upload { message: e.to_string() })?
                        .map_err(|e| BootError::Upload { message: e.to_string() })?,
                    _ => return Err(protocol(said)),
                };
                progress(BootStep::Starting);
                return Ok(Started { booted, reader, writer, child, stderr });
            }
            "FAIL" => {
                if let Some(job) = upload.take() {
                    job.abort();
                }
                return Err(match rest.split_once(' ') {
                    Some(("noagent", arch)) => {
                        let message = AgentArch::parse(arch).map_or_else(
                            || format!("GitVolt has no remote agent for {arch} machines"),
                            |a| source.missing(a).message,
                        );
                        BootError::NoAgent { arch: arch.to_string(), message }
                    }
                    _ => BootError::from_fail(rest),
                });
            }
            _ => return Err(protocol(said)),
        }
    }
}

/// The agent's bytes after their line: `<format> <size> <sha256>`. The remote reads exactly
/// `size` of them; nothing else is written until the agent says hello.
async fn send(file: AgentFile, mut stdin: ChildStdin) -> std::io::Result<ChildStdin> {
    let f = tokio::fs::File::open(&file.path).await?;
    stdin.write_all(format!("{} {} {}\n", file.format.name(), file.size, file.sha256).as_bytes()).await?;
    let sent = tokio::io::copy(&mut f.take(file.size), &mut stdin).await?;
    if sent != file.size {
        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "the agent's file got shorter"));
    }
    stdin.flush().await?;
    Ok(stdin)
}

/// ssh refused the host's key: unknown with `StrictHostKeyChecking=yes`, or changed.
fn host_key_failed(stderr: &str) -> bool {
    stderr.contains("Host key verification failed") || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
}

/// A Windows host's shell given the bootstrap, in any language Windows speaks: cmd reads its `||` and looks for a
/// program `fail` (and ends with 255, as ssh's own failures do), PowerShell looks for `sh`; with a `sh` on the PATH,
/// Windows PowerShell hands it the script without its double quotes. A Unix shell without a `sh` ends with 126 or 127.
fn windows_host(code: Option<i32>, stderr: &str) -> bool {
    !matches!(code, Some(126 | 127))
        && ["'fail'", "\"fail\"", "'sh'", "\"sh\"", "CommandNotFoundException", "syntax error: unexpected end of file"]
            .iter()
            .any(|s| stderr.contains(s))
}

/// The remote end closed before READY: why, from its exit status and stderr.
async fn ended(child: &mut Child, stderr: &KeptStderr, spoke: bool, program: &str) -> BootError {
    let code = tokio::time::timeout(EXIT_WAIT, child.wait()).await.ok().and_then(Result::ok).and_then(|s| s.code());
    let said = stderr_tail(stderr).await;
    let or = |fallback: String| if said.trim().is_empty() { fallback } else { said.trim().to_string() };
    let ssh = program.ends_with("ssh") || program.ends_with("ssh.exe");
    match (code, spoke) {
        (_, false) if ssh && windows_host(code, &said) => BootError::Windows { said: said.trim().to_string() },
        (Some(255), false) if ssh => {
            if host_key_failed(&said) {
                return BootError::HostKey { message: said.trim().to_string() };
            }
            BootError::Ssh { message: or("ssh couldn't connect (exit status 255)".into()) }
        }
        (Some(126 | 127), false) => BootError::NoShell { message: said },
        _ => BootError::Failed {
            message: format!(
                "The remote ended before GitVolt's agent started ({})",
                code.map_or("no exit status".into(), |c| format!("exit status {c}"))
            ),
            stderr: said,
        },
    }
}

#[cfg(test)]
mod tests;

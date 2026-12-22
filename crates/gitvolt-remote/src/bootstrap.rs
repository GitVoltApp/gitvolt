//! Starting the agent on a remote (docs/decisions/remote-agent.md, "Starting the agent"): one
//! connection through the system's own `ssh` (or `docker exec -i`, `podman exec -i`) runs a short
//! POSIX `sh` script ([`script`], `bootstrap.sh`), which checks the platform and the agent's
//! folder, asks for the agent if this version isn't there, and then runs it in its place: the
//! connection's stdin and stdout become the pipe [`AgentClient`] speaks. On a Windows machine the
//! same ssh command starts Windows PowerShell instead ([`LOADER`]), and `bootstrap.ps1` does the same.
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
use gitvolt_core::updates::agent::{AgentDownloads, AgentFile, AgentFormat, AgentTarget, KEY_LEN};
use gitvolt_core::updates::release::sha256_file;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const SCRIPT: &str = include_str!("bootstrap.sh");
const WINDOWS_SCRIPT: &str = include_str!("bootstrap.ps1");
/// What the ssh command has Windows PowerShell run: it says `GITVOLT-BOOT WINDOWS`, reads `bootstrap.ps1` (its size on a
/// line, then its bytes) from the connection, and runs it, `$i` the connection's stdin. cmd's command line (8,191
/// characters) has no room for the script itself.
///
/// - It's quoted by cmd (`"`), by sh and by PowerShell (`'`), so it has neither, nor `%`, `\` or `!`: `echo` makes its
///   strings.
/// - .NET's own stdin stream waits on the handle before it reads, which never ends on the overlapped pipes OpenSSH for
///   Windows gives its programs; a pipe stream over the same handle (the private field `_handle`) reads at once. A .NET
///   without that field says so.
/// - A machine whose policy keeps PowerShell in its constrained language says so: nothing of this runs there.
const LOADER: &str = "if($ExecutionContext.SessionState.LanguageMode -ne 0){echo GITVOLT-BOOT` FAIL` language;exit 3};\
    $h=[Console]::OpenStandardInput();$f=$h.GetType().GetField((echo _handle),36);if($f){$f=$f.GetValue($h)};\
    if($f -isnot [Runtime.InteropServices.SafeHandle]){echo GITVOLT-BOOT` FAIL` dotnet` _handle;exit 3};\
    $i=New-Object IO.Pipes.AnonymousPipeClientStream([IO.Pipes.PipeDirection]1,\
    (New-Object Microsoft.Win32.SafeHandles.SafePipeHandle($f.DangerousGetHandle(),$false)));\
    [Console]::Out.Write((echo GITVOLT-BOOT` WINDOWS`n));$n=0;while(($c=$i.ReadByte()) -gt 47){$n=$n*10+$c-48};\
    $b=New-Object byte[] $n;$k=0;while($k -lt $n){$r=$i.Read($b,$k,$n-$k);if($r -lt 1){exit 4};$k+=$r};\
    .([scriptblock]::Create([Text.Encoding]::UTF8.GetString($b)))";
/// How the ssh command starts it: no profile (a user's could print, or read stdin), and PowerShell's own host leaves
/// stdin alone.
const POWERSHELL: &str = "powershell -NoProfile -NonInteractive -InputFormat None -Command";
/// Each of the bootstrap's lines starts with it; anything else before READY is a login script's noise.
const MARK: &str = "GITVOLT-BOOT ";
/// A line of the bootstrap's at most, and the noise before it.
const LINE: u64 = 4096;
const NOISE: usize = 64 * 1024;
/// Once the remote end closed without a word: how long its exit status may take.
const EXIT_WAIT: Duration = Duration::from_secs(5);
/// A development build's agent: a `gitvolt-agent` built for the remote, sent as it is.
pub const LOCAL_AGENT_VAR: &str = "GITVOLT_AGENT_BINARY";

/// What a Windows path in the form, and a Windows machine at the end of ssh, are told while the agent this app pins has
/// no Windows build ([`has_windows`]).
pub const WINDOWS_HOST: &str = "Windows machines aren't supported as remotes yet: the remote must be Linux";

/// How the app reaches the remote: the bootstrap and then the agent run at the end of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// `ssh [-p <port>] <options> -- <destination> "<the script, for any login shell>"` ([`login_line`]).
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
                c.arg("--").arg(destination).arg(login_line(script));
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

/// The one line ssh hands the remote's login shell, which starts `sh` with the script on Linux, and Windows PowerShell
/// with [`LOADER`] on a Windows machine, whatever shell its sshd has there: `true '<cmd's>' \'' ; <PowerShell's> #'; sh -c
/// '<script>' sh '<loader>'`. The script has no single quote in it.
///
/// - A Unix shell (csh and fish too) sees `true` with arguments it ignores (`\'` is a quote of its own), then runs `sh`,
///   and nothing after it. No `exec`: a restricted shell refuses it.
/// - cmd knows no single quotes: it can't find `true`, starts PowerShell after the `&`, and skips the rest as a `rem`.
/// - PowerShell finds no `true` either. A backslash is nothing special to it, so `\''` ends there, what's next runs, and
///   the rest is a comment: a `sh` on that machine's PATH never gets the script, its quotes lost. On Linux it hands the
///   whole line, its own last argument, to `sh`.
/// - Git for Windows' (MSYS2's, Cygwin's) sh is a Unix shell: the script itself starts PowerShell with the loader.
fn login_line(script: &str) -> String {
    let quoted = LOADER.replace('`', "``").replace('$', "`$");
    let there =
        format!("if($IsLinux){{sh -c ([Environment]::GetCommandLineArgs()[-1])}}else{{{POWERSHELL} \"{quoted}\"}}");
    format!("true ' & {POWERSHELL} \"{LOADER}\" & rem ' \\'' ; {there} #'; sh -c '{script}' sh '{LOADER}'")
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
    /// `/tmp/gitvolt-<uid>`: kept across logouts until a reboot. `%LOCALAPPDATA%\Temp\gitvolt-agent` on Windows.
    #[default]
    Tmp,
    /// `$XDG_RUNTIME_DIR/gitvolt` (`/tmp/gitvolt-<uid>` without one): in memory, cleared at logout. Windows has none:
    /// its temp folder.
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
pub fn script(
    version: Option<&str>,
    keys: &[(AgentTarget, String)],
    options: &BootOptions,
) -> Result<String, BootError> {
    script_for(version, keys, options, None)
}

/// [`script`] for the connection `session` names (hex digits, the same each time it reconnects): an agent of that
/// session still running there (a link that dropped without the remote noticing) is stopped by the new one.
pub fn script_for(
    version: Option<&str>,
    keys: &[(AgentTarget, String)],
    options: &BootOptions,
    session: Option<&str>,
) -> Result<String, BootError> {
    let session = checked_values(version, keys, session)?;
    let version = version.unwrap_or("");
    let key = |target| keys.iter().find(|(a, _)| *a == target).map_or("", |(_, k)| k.as_str());
    let folder = match &options.folder {
        AgentFolder::Tmp => "tmp",
        AgentFolder::Runtime => "runtime",
        AgentFolder::Cache => "cache",
        // A Windows machine's: it's told in its own script, and this one refuses it.
        AgentFolder::Named(p) if windows_folder(p).is_some() => "",
        AgentFolder::Named(p) => {
            let fine = p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/@+- ".contains(&b));
            if !p.starts_with('/') || !fine || p.trim_end_matches('/').is_empty() {
                return Err(not_a_folder(p));
            }
            p.trim_end_matches('/')
        }
    };
    let values = format!(
        "V=\"{version}\"; KX=\"{}\"; KA=\"{}\"; W=\"{folder}\"; KEEP={}; SID=\"{session}\";",
        key(AgentTarget::LinuxX86_64),
        key(AgentTarget::LinuxAarch64),
        u8::from(options.keep)
    );
    let body = SCRIPT.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect::<Vec<_>>();
    Ok(format!("{values} {}", body.join(" ")))
}

/// [`script_for`]'s counterpart on a Windows machine: `bootstrap.ps1` without its comments, the app's values first, as
/// the loader reads it.
pub fn windows_script(
    version: Option<&str>,
    keys: &[(AgentTarget, String)],
    options: &BootOptions,
    session: Option<&str>,
) -> Result<String, BootError> {
    let session = checked_values(version, keys, session)?;
    let key = |target| keys.iter().find(|(a, _)| *a == target).map_or("", |(_, k)| k.as_str());
    let folder = match &options.folder {
        AgentFolder::Tmp | AgentFolder::Runtime => "tmp",
        AgentFolder::Cache => "cache",
        AgentFolder::Named(p) => windows_folder(p).ok_or_else(|| not_a_folder(p))?,
    };
    // Each value is letters, digits and a few signs, none a quote (PowerShell takes typographic ones too).
    let values = format!(
        "$Version='{}'\n$KeyX='{}'\n$KeyA='{}'\n$Where='{folder}'\n$Keep=${}\n$Session='{session}'\n",
        version.unwrap_or(""),
        key(AgentTarget::WindowsX86_64),
        key(AgentTarget::WindowsAarch64),
        options.keep
    );
    let body = WINDOWS_SCRIPT.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    Ok(values + &body.collect::<Vec<_>>().join("\n"))
}

/// A folder on a Windows machine the agent may use, as typed: a drive, then names of letters, digits, spaces and
/// `._~@+-()`, none only dots (`..`: its parent is what the script checks); without its last separator.
pub fn windows_folder(p: &str) -> Option<&str> {
    let rest = p.strip_prefix(|c: char| c.is_ascii_alphabetic())?.strip_prefix(':')?;
    let fine = rest.starts_with(['\\', '/']) && rest.chars().all(|c| c.is_alphanumeric() || "\\/._~@+-() ".contains(c));
    let mut names = rest.split(['\\', '/']).filter(|n| !n.is_empty()).peekable();
    let named = names.peek().is_some() && names.all(|n| !n.trim_matches([' ', '.']).is_empty());
    (fine && named).then(|| p.trim_end_matches(['\\', '/']))
}

fn not_a_folder(p: &str) -> BootError {
    BootError::Invalid {
        message: format!("\"{p}\" can't be the agent's folder: an absolute path of letters, digits, spaces and ._/@+-"),
    }
}

/// The session (`""`: none), once it, the version and the keys are what goes into a script: nothing its shell reads.
fn checked_values<'a>(
    version: Option<&str>,
    keys: &[(AgentTarget, String)],
    session: Option<&'a str>,
) -> Result<&'a str, BootError> {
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
    Ok(session)
}

/// Where the agent comes from.
pub trait AgentSource: Send + Sync {
    /// What its `--version` must answer; `None`: any (a local build, keyed by its digest).
    fn version(&self) -> Option<String>;
    /// Its folder key on the remote for `target`; `None` when there's no agent for `target` here.
    fn key(&self, target: AgentTarget) -> Option<String>;
    /// Why there's none for `target`.
    fn missing(&self, target: AgentTarget) -> GbError {
        GbError::new(GbErrorKind::InvalidInput, format!("GitVolt has no remote agent for {} machines", target.name()))
    }
    /// Whether `file` has the agent for `target` at hand, or must download it first (progress says which).
    fn cached(&self, _target: AgentTarget, _formats: &[AgentFormat]) -> bool {
        true
    }
    /// The agent for `target` in one of `formats` (the remote's, best first), ready to send.
    fn file<'a>(&'a self, target: AgentTarget, formats: &'a [AgentFormat])
    -> BoxFuture<'a, Result<AgentFile, GbError>>;
}

impl AgentSource for AgentDownloads {
    fn version(&self) -> Option<String> {
        Some(AgentDownloads::version(self).to_string())
    }

    fn key(&self, target: AgentTarget) -> Option<String> {
        AgentDownloads::key(self, target)
    }

    fn missing(&self, target: AgentTarget) -> GbError {
        AgentDownloads::missing(self, target)
    }

    fn cached(&self, target: AgentTarget, formats: &[AgentFormat]) -> bool {
        formats.iter().find(|f| **f != AgentFormat::Raw).is_some_and(|f| AgentDownloads::cached(self, target, *f))
    }

    fn file<'a>(
        &'a self,
        target: AgentTarget,
        formats: &'a [AgentFormat],
    ) -> BoxFuture<'a, Result<AgentFile, GbError>> {
        Box::pin(async move {
            // The release has xz and gzip; the remote lists what it can unpack, best first.
            let Some(format) = formats.iter().copied().find(|f| *f != AgentFormat::Raw) else {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    "The remote has neither xz nor gzip to unpack GitVolt's agent with",
                ));
            };
            self.get(target, format).await
        })
    }
}

/// A local `gitvolt-agent` (`cargo build -p gitvolt-agent`), sent as it is: for development and
/// tests. Its system and architecture come from its header (ELF or PE), its key from its digest.
pub struct LocalAgent {
    file: AgentFile,
}

impl LocalAgent {
    pub fn open(path: &Path) -> Result<LocalAgent, GbError> {
        use std::io::Read;
        let io = |e: std::io::Error| GbError::new(GbErrorKind::Io, format!("{}: {e}", path.display()));
        let mut head = Vec::new();
        std::fs::File::open(path).and_then(|f| f.take(4096).read_to_end(&mut head)).map_err(io)?;
        let target = program_target(&head).ok_or_else(|| {
            GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} isn't a 64-bit Linux or Windows program for x86_64 or aarch64", path.display()),
            )
        })?;
        let size = std::fs::metadata(path).map_err(io)?.len();
        let sha256 = sha256_file(path).map_err(io)?;
        Ok(LocalAgent { file: AgentFile { target, format: AgentFormat::Raw, path: path.to_path_buf(), size, sha256 } })
    }

    /// The agent `GITVOLT_AGENT_BINARY` names, if it's set.
    pub fn from_env() -> Option<Result<LocalAgent, GbError>> {
        std::env::var_os(LOCAL_AGENT_VAR).filter(|p| !p.is_empty()).map(|p| LocalAgent::open(Path::new(&p)))
    }

    pub fn target(&self) -> AgentTarget {
        self.file.target
    }
}

/// What a program's first 4 KB say it runs on: a little-endian 64-bit ELF's machine (62 is x86_64, 183 aarch64), or a
/// PE's (0x8664 and 0xAA64), whose header the DOS one's offset at 60 finds.
fn program_target(head: &[u8]) -> Option<AgentTarget> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(head.get(at..at + 2)?.try_into().ok()?));
    if head.starts_with(b"\x7fELF\x02\x01") {
        return match u16_at(18)? {
            62 => Some(AgentTarget::LinuxX86_64),
            183 => Some(AgentTarget::LinuxAarch64),
            _ => None,
        };
    }
    let pe = u32::from_le_bytes(head.get(60..64)?.try_into().ok()?) as usize;
    if !head.starts_with(b"MZ") || !head.get(pe..)?.starts_with(b"PE\0\0") {
        return None;
    }
    match u16_at(pe + 4)? {
        0x8664 => Some(AgentTarget::WindowsX86_64),
        0xAA64 => Some(AgentTarget::WindowsAarch64),
        _ => None,
    }
}

impl AgentSource for LocalAgent {
    fn version(&self) -> Option<String> {
        None
    }

    fn key(&self, target: AgentTarget) -> Option<String> {
        (target == self.file.target).then(|| self.file.sha256[..KEY_LEN].to_string())
    }

    fn missing(&self, target: AgentTarget) -> GbError {
        GbError::new(
            GbErrorKind::InvalidInput,
            format!(
                "{} is GitVolt's agent for {}, and the remote is {}",
                self.file.path.display(),
                self.file.target.name(),
                target.name()
            ),
        )
    }

    fn file<'a>(&'a self, target: AgentTarget, _: &'a [AgentFormat]) -> BoxFuture<'a, Result<AgentFile, GbError>> {
        let file = (target == self.file.target).then(|| self.file.clone()).ok_or_else(|| self.missing(target));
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
    /// The same at the end of ssh: the login shell there couldn't run `sh`. Its own words.
    NoLoginSh { message: String },
    /// A program the bootstrap needs isn't there.
    MissingTool { tool: String },
    /// A Windows machine, and this app's agent has no Windows build (0.1.0).
    Windows,
    /// A Windows machine whose shell didn't start Windows PowerShell: what it said.
    NoPowerShell { said: String },
    /// A Windows machine whose policy (AppLocker, App Control) limits what PowerShell may do.
    PowerShellLimited,
    /// Windows PowerShell there has no such part of .NET, which the bootstrap reaches into.
    PowerShellDotnet { missing: String },
    /// Windows didn't let the agent run: a policy, or its virus protection. Its own words.
    Blocked { folder: String, message: String },
    /// Not a 64-bit machine there's an agent for: `uname -sm`'s answer. `windows`: whether this app has Windows agents.
    Unsupported { uname: String, windows: bool },
    /// This app has no agent for the remote's architecture.
    NoAgent { arch: String, message: String },
    /// The folder couldn't be made (its parent is missing, or not writable).
    NoFolder { folder: String },
    /// The folder isn't this user's private one (another user made it, a link, not 0700):
    /// refused, never repaired.
    NotPrivate { folder: String },
    /// Other accounts of a Windows machine may replace what's in this folder, where the user named the agent's.
    OpenParent { folder: String },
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
            BootError::NoLoginSh { .. } => {
                f.write_str("The login shell on the remote couldn't run sh, which GitVolt starts its agent with")
            }
            BootError::MissingTool { tool } => {
                write!(f, "The remote has no {tool}, which GitVolt needs to start its agent")
            }
            BootError::Windows => f.write_str(WINDOWS_HOST),
            BootError::NoPowerShell { .. } => f.write_str(
                "This is a Windows machine, and Windows PowerShell, which GitVolt starts its agent with, didn't run there",
            ),
            BootError::PowerShellLimited => f.write_str(
                "A policy on this Windows machine limits what PowerShell may run (constrained language mode), so GitVolt \
                 can't start its agent there",
            ),
            BootError::PowerShellDotnet { missing } => write!(
                f,
                "Windows PowerShell on this machine isn't one GitVolt knows how to start its agent with (its .NET has no \
                 {missing})"
            ),
            BootError::Blocked { folder, message } => {
                write!(f, "Windows on the remote didn't let GitVolt's agent run from {folder}: {message}")
            }
            BootError::Unsupported { uname, windows } => {
                let systems = if *windows { "64-bit Linux and Windows" } else { "64-bit Linux" };
                write!(f, "GitVolt's agent runs on {systems} (x86_64 or arm64); this machine is {uname}")
            }
            BootError::NoAgent { message, .. } => f.write_str(message),
            BootError::NoFolder { folder } => write!(f, "Couldn't make {folder} on the remote"),
            BootError::NotPrivate { folder } => write!(
                f,
                "{folder} on the remote isn't this user's private folder (another user may have made it), so \
                 GitVolt doesn't use it"
            ),
            BootError::OpenParent { folder } => write!(
                f,
                "Other accounts on the remote can replace what's in {folder}, so GitVolt doesn't keep its agent there"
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
            | BootError::NoLoginSh { message }
            | BootError::NoPowerShell { said: message } => Some(message.clone()),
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
            "platform" => BootError::Unsupported { uname: detail, windows: false },
            "language" => BootError::PowerShellLimited,
            "dotnet" => BootError::PowerShellDotnet { missing: detail },
            "blocked" => {
                let (folder, message) = detail.split_once('|').unwrap_or((&detail, ""));
                BootError::Blocked { folder: folder.into(), message: message.into() }
            }
            "nofolder" => BootError::NoFolder { folder: detail },
            "folder" => BootError::NotPrivate { folder: detail },
            "parent" => BootError::OpenParent { folder: detail },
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
    pub sent: Option<(AgentTarget, AgentFormat)>,
    /// What the remote printed that wasn't the bootstrap's (a login script's), in order.
    pub noise: Vec<String>,
}

/// Where a start is, for the UI to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootStep {
    /// ssh (or `docker exec`) connects, and the bootstrap checks the remote.
    Connecting,
    /// This version's agent for the remote's system and architecture is being downloaded: once per version.
    Downloading { target: AgentTarget },
    /// The agent is being sent over the connection: the first time on that machine, or after an update.
    Uploading { target: AgentTarget, size: u64 },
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

/// A start's command, and what a Windows machine at its end is told: its own script, for the loader that answers there.
pub struct BootCommand {
    /// The caller adds the environment (askpass, for ssh's prompts).
    pub cmd: Command,
    /// `None`: this app has no agent for Windows. `Err`: what was asked for can't be done there.
    windows: Option<Result<String, BootError>>,
}

/// A command already made (`transport.command(&script(…))`), for a Linux remote.
impl From<Command> for BootCommand {
    fn from(cmd: Command) -> Self {
        BootCommand { cmd, windows: None }
    }
}

/// The command [`start`] runs: the bootstrap for `source`'s agent with `options`, at the end of `transport`. The
/// caller adds the environment (askpass, for ssh's prompts) and gives it to [`start_command_with`].
pub fn command(
    transport: &Transport,
    options: &BootOptions,
    source: &dyn AgentSource,
) -> Result<BootCommand, BootError> {
    command_for(transport, options, source, None)
}

/// [`command`] for a connection's `session` ([`script_for`]).
pub fn command_for(
    transport: &Transport,
    options: &BootOptions,
    source: &dyn AgentSource,
    session: Option<&str>,
) -> Result<BootCommand, BootError> {
    let keys = AgentTarget::ALL.iter().filter_map(|a| source.key(*a).map(|k| (*a, k))).collect::<Vec<_>>();
    let version = source.version();
    Ok(BootCommand {
        cmd: transport.command(&script_for(version.as_deref(), &keys, options, session)?),
        windows: has_windows(source).then(|| windows_script(version.as_deref(), &keys, options, session)),
    })
}

/// Whether `source` has an agent for Windows machines.
pub fn has_windows(source: &dyn AgentSource) -> bool {
    AgentTarget::WINDOWS.iter().any(|t| source.key(*t).is_some())
}

/// [`start`] over a command already made, with the caller's environment added.
pub async fn start_command(
    cmd: impl Into<BootCommand>,
    source: &dyn AgentSource,
    settings: AgentSettings,
    calls: CallHandler,
) -> Result<Remote, BootError> {
    start_command_with(cmd, source, settings, calls, std::sync::Arc::new(|_| {})).await
}

/// [`start_command`], telling `progress` each step.
pub async fn start_command_with(
    cmd: impl Into<BootCommand>,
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
    cmd: impl Into<BootCommand>,
    source: &dyn AgentSource,
    progress: &Progress,
) -> Result<Started, BootError> {
    let BootCommand { mut cmd, mut windows } = cmd.into();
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
            // Windows PowerShell's loader: the script it waits for.
            "WINDOWS" => {
                let script = windows.take().ok_or(BootError::Windows)??;
                let Some(stdin) = writer.as_mut() else { return Err(protocol(said)) };
                let sent = async {
                    stdin.write_all(format!("{}\n{script}", script.len()).as_bytes()).await?;
                    stdin.flush().await
                };
                sent.await.map_err(|e| BootError::Failed {
                    message: format!("The connection to the remote broke: {e}"),
                    stderr: String::new(),
                })?;
            }
            "NEED" => {
                let Some(stdin) = writer.take() else { return Err(protocol(said)) };
                let mut words = rest.split(' ');
                let target = words.next().and_then(AgentTarget::parse).ok_or_else(|| protocol(said))?;
                booted.offered = words.filter_map(AgentFormat::parse).collect();
                if !source.cached(target, &booted.offered) {
                    progress(BootStep::Downloading { target });
                }
                let file = source.file(target, &booted.offered).await.map_err(|e| BootError::Source(Box::new(e)))?;
                if !booted.offered.contains(&file.format) {
                    return Err(BootError::Source(Box::new(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("The remote can't unpack GitVolt's agent ({})", file.format.name()),
                    ))));
                }
                booted.sent = Some((target, file.format));
                progress(BootStep::Uploading { target, size: file.size });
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
                        let message = AgentTarget::parse(arch).map_or_else(
                            || format!("GitVolt has no remote agent for {arch} machines"),
                            |a| source.missing(a).message,
                        );
                        BootError::NoAgent { arch: arch.to_string(), message }
                    }
                    Some(("platform", uname)) => {
                        BootError::Unsupported { uname: uname.into(), windows: has_windows(source) }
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

/// A Windows machine's shell that couldn't start PowerShell, in any language Windows speaks: cmd and PowerShell look
/// for a program `true` first ([`login_line`]). A Unix shell without a `sh` ends with 126 or 127.
fn windows_host(code: Option<i32>, stderr: &str) -> bool {
    !matches!(code, Some(126 | 127))
        && ["'true'", "\"true\"", "CommandNotFoundException"].iter().any(|s| stderr.contains(s))
}

/// The remote end closed before READY: why, from its exit status and stderr.
async fn ended(child: &mut Child, stderr: &KeptStderr, spoke: bool, program: &str) -> BootError {
    let code = tokio::time::timeout(EXIT_WAIT, child.wait()).await.ok().and_then(Result::ok).and_then(|s| s.code());
    let said = stderr_tail(stderr).await;
    let or = |fallback: String| if said.trim().is_empty() { fallback } else { said.trim().to_string() };
    let ssh = program.ends_with("ssh") || program.ends_with("ssh.exe");
    match (code, spoke) {
        (_, false) if ssh && windows_host(code, &said) => BootError::NoPowerShell { said: said.trim().to_string() },
        (Some(255), false) if ssh => {
            if host_key_failed(&said) {
                return BootError::HostKey { message: said.trim().to_string() };
            }
            BootError::Ssh { message: or("ssh couldn't connect (exit status 255)".into()) }
        }
        (Some(126 | 127), false) if ssh => BootError::NoLoginSh { message: said },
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

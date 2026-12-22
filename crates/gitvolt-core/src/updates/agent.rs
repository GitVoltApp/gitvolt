//! The remote agent's download (docs/decisions/remote-agent.md): the `gitvolt-agent` for the
//! remote's system and architecture (static musl on Linux, static CRT on Windows), from the agent's
//! own GitHub release (`agent/v<version>`, its own release line, apart from the app's `v<version>`),
//! kept only if its SHA-256 is the one this build carries for it.
//!
//! - **The pins.** `packaging/agent.json` names the one agent version the app sends and its
//!   assets' SHA-256s (`just pin-agent <version>` writes it from the published release's
//!   `SHA256SUMS`, so the pins come from the bytes actually published). A packaged build carries it
//!   ([`PINS_JSON`], read at compile time), so a release asset swapped after it's pinned is refused.
//!   A build from source carries none and downloads nothing; it can point at a local agent instead
//!   (`gitvolt_remote::bootstrap::LocalAgent`).
//! - **The assets.** `gitvolt-agent-<version>-linux-<arch>.xz`, and `.gz` for a remote without
//!   `xz` (busybox has it, most distributions' container images don't); from 0.2.0 also
//!   `gitvolt-agent-<version>-windows-<arch>.gz` (Windows unpacks gzip by itself, not xz). A pinned
//!   version without the Windows ones (0.1.0) serves Linux remotes only. The app never runs or
//!   unpacks them: the remote does.
//! - **The cache.** `<dir>/<agent version>/`, one file per asset, checked again before each use. An
//!   app update that pins another agent version gets its own folder: `refresh` fetches what the
//!   previous one had fetched and removes the old folders.
//! - **Opt-in.** Nothing is downloaded until the user turns remote repositories on (`set_enabled`,
//!   from the app's `remoteRepositories` setting): "Download and enable" fetches both Linux
//!   agents (`fetch`), and only then does a connection (the first to a Windows machine) or an update
//!   download one.
//!
//! Core speaks no HTTP: the `UpdateSource` (gitvolt-forge's `GitHubReleases`) downloads, with the
//! Network settings' proxy and trust, and only from the release download URLs.

use super::release::{parse_sums, sha256_file};
use super::version::Version;
use super::{DownloadProgress, RELEASES_REPO, UpdateSource};
use crate::error::{GbError, GbErrorKind};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// `packaging/agent.json`, as committed: the agent version the app pins and its assets' SHA-256s. Only a packaged build
/// uses it (the app's `main.rs`); until `just pin-agent` has run its digests are placeholders, which [`AgentPins::parse`]
/// refuses, and so does the release workflow.
pub const PINS_JSON: &str = include_str!("../../../../packaging/agent.json");
/// Where releases are downloaded from (`GitHubReleases`'s web base).
pub const GITHUB_WEB: &str = "https://github.com";
/// The agent's release tags: `agent/v0.1.0`.
pub const TAG_PREFIX: &str = "agent/v";
/// An agent's folder on the remote is keyed by its version and this many hex digits of its
/// digest (the `.xz` asset's, whichever format is sent).
pub const KEY_LEN: usize = 16;

/// The agent a build sends: its version and its release assets' SHA-256s (`packaging/agent.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPins {
    /// Plain: `0.1.0`.
    pub version: String,
    /// Asset name to lowercase hex digest.
    pub sha256: HashMap<String, String>,
}

#[derive(Deserialize)]
struct PinsFile {
    version: String,
    sha256: HashMap<String, String>,
}

impl AgentPins {
    /// `packaging/agent.json`, strictly: a plain version, and a 64-digit hex SHA-256 for each of its assets and nothing
    /// else: the four Linux ones (both architectures, `.xz` and `.gz`), and from 0.2.0 both Windows ones (`.gz`; all or
    /// none). A placeholder digest is refused, saying how to pin.
    pub fn parse(json: &str) -> Result<AgentPins, String> {
        let file: PinsFile =
            serde_json::from_str(json).map_err(|e| format!("packaging/agent.json isn't the agent's pins: {e}"))?;
        let version = file.version;
        match Version::parse(&version) {
            Some(v) if !version.starts_with('v') && v.without_build() == version => {}
            _ => return Err(format!("packaging/agent.json: \"{version}\" isn't a plain agent version")),
        }
        let assets = |targets: &[AgentTarget]| {
            let mut names: Vec<String> =
                targets.iter().flat_map(|t| t.formats().iter().filter_map(|f| asset_name(&version, *t, *f))).collect();
            names.sort();
            names
        };
        let mut got: Vec<String> = file.sha256.keys().cloned().collect();
        got.sort();
        let want = assets(&AgentTarget::ALL);
        if got != want && got != assets(&AgentTarget::LINUX) {
            return Err(format!("packaging/agent.json names {got:?}, not agent {version}'s assets {want:?}"));
        }
        if file.sha256.values().any(|h| !is_digest(h)) {
            return Err(format!(
                "packaging/agent.json has placeholder digests: publish agent/v{version}, then run `just pin-agent \
                 {version}`"
            ));
        }
        let sha256 = file.sha256.into_iter().map(|(k, v)| (k, v.to_ascii_lowercase())).collect();
        Ok(AgentPins { version, sha256 })
    }

    /// `sha256sum` lines for `version`'s assets (a test's): a damaged line is no pin, and never a panic.
    pub fn from_sums(version: &str, sums: &str) -> AgentPins {
        AgentPins { version: version.to_string(), sha256: parse_sums(sums) }
    }
}

fn is_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The remote's system and architecture: what the release builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentTarget {
    LinuxX86_64,
    LinuxAarch64,
    WindowsX86_64,
    WindowsAarch64,
}

impl AgentTarget {
    pub const LINUX: [AgentTarget; 2] = [AgentTarget::LinuxX86_64, AgentTarget::LinuxAarch64];
    pub const WINDOWS: [AgentTarget; 2] = [AgentTarget::WindowsX86_64, AgentTarget::WindowsAarch64];
    pub const ALL: [AgentTarget; 4] =
        [AgentTarget::LinuxX86_64, AgentTarget::LinuxAarch64, AgentTarget::WindowsX86_64, AgentTarget::WindowsAarch64];

    /// As messages name it: Linux by its architecture alone.
    pub fn name(self) -> &'static str {
        match self {
            AgentTarget::LinuxX86_64 => "x86_64",
            AgentTarget::LinuxAarch64 => "aarch64",
            AgentTarget::WindowsX86_64 => "Windows x86_64",
            AgentTarget::WindowsAarch64 => "Windows aarch64",
        }
    }

    pub fn is_windows(self) -> bool {
        AgentTarget::WINDOWS.contains(&self)
    }

    /// As the release's assets and the bootstraps name it: `linux-x86_64`.
    fn slug(self) -> &'static str {
        match self {
            AgentTarget::LinuxX86_64 => "linux-x86_64",
            AgentTarget::LinuxAarch64 => "linux-aarch64",
            AgentTarget::WindowsX86_64 => "windows-x86_64",
            AgentTarget::WindowsAarch64 => "windows-aarch64",
        }
    }

    /// The bootstraps' word for it: `x86_64` or `aarch64` on Linux, `windows-x86_64`, `windows-aarch64`.
    pub fn parse(s: &str) -> Option<AgentTarget> {
        AgentTarget::ALL.into_iter().find(|t| t.slug().strip_prefix("linux-").unwrap_or(t.slug()) == s)
    }

    /// The formats the release has it in, the one its folder key comes from first. Windows unpacks gzip by itself
    /// (.NET), and has no xz.
    pub fn formats(self) -> &'static [AgentFormat] {
        match self.is_windows() {
            false => &[AgentFormat::Xz, AgentFormat::Gzip],
            true => &[AgentFormat::Gzip],
        }
    }
}

/// How the agent travels to the remote; the remote unpacks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentFormat {
    Xz,
    Gzip,
    /// As it is: a local build's (`LocalAgent`).
    Raw,
}

impl AgentFormat {
    /// The bootstrap's word for it.
    pub fn name(self) -> &'static str {
        match self {
            AgentFormat::Xz => "xz",
            AgentFormat::Gzip => "gzip",
            AgentFormat::Raw => "raw",
        }
    }

    pub fn parse(s: &str) -> Option<AgentFormat> {
        match s {
            "xz" => Some(AgentFormat::Xz),
            "gzip" => Some(AgentFormat::Gzip),
            "raw" => Some(AgentFormat::Raw),
            _ => None,
        }
    }

    fn extension(self) -> Option<&'static str> {
        match self {
            AgentFormat::Xz => Some("xz"),
            AgentFormat::Gzip => Some("gz"),
            AgentFormat::Raw => None,
        }
    }
}

/// The release asset's name: `gitvolt-agent-2.1.0-linux-x86_64.xz`. `None` for `Raw`, which no
/// release has.
pub fn asset_name(version: &str, target: AgentTarget, format: AgentFormat) -> Option<String> {
    Some(format!("gitvolt-agent-{version}-{}.{}", target.slug(), format.extension()?))
}

/// An agent ready to send: the file, its size and SHA-256, as the bootstrap checks them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFile {
    pub target: AgentTarget,
    pub format: AgentFormat,
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

/// How far `fetch` has got: the agent it's downloading, and the bytes received so far.
pub type FetchProgress = Arc<dyn Fn(AgentTarget, u64) + Send + Sync>;

/// The pinned agent version's agents, downloaded when the user turns remote repositories on, or when a remote first
/// needs one in a format not fetched then, and kept.
pub struct AgentDownloads {
    source: Arc<dyn UpdateSource>,
    web: String,
    /// The agent's (plain), as pinned; empty in a build without pins.
    version: String,
    pins: HashMap<String, String>,
    dir: PathBuf,
    /// One download at a time: two connections at once share it.
    busy: tokio::sync::Mutex<()>,
    /// Remote repositories are on: only then may `get` and `refresh` ask the network.
    enabled: AtomicBool,
}

impl AgentDownloads {
    /// `pins`: [`PINS_JSON`]'s in a packaged build, a test's, or `None` (a build from source); `dir`: the cache's root
    /// (`<data>/remote-agent`); `web`: [`GITHUB_WEB`], or a test server's.
    pub fn new(source: Arc<dyn UpdateSource>, web: &str, pins: Option<AgentPins>, dir: PathBuf) -> Self {
        let AgentPins { version, sha256 } =
            pins.unwrap_or(AgentPins { version: String::new(), sha256: HashMap::new() });
        Self {
            source,
            web: web.trim_end_matches('/').to_string(),
            version,
            pins: sha256,
            dir,
            busy: tokio::sync::Mutex::new(()),
            enabled: AtomicBool::new(false),
        }
    }

    /// Remote repositories turned on or off: off, nothing is downloaded but by `fetch`.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Whether this build carries the agents' SHA-256s: a packaged one does, a build from source doesn't.
    pub fn has_pins(&self) -> bool {
        !self.pins.is_empty()
    }

    /// Where the pinned version's agents are kept.
    pub fn version_dir(&self) -> PathBuf {
        self.dir.join(&self.version)
    }

    /// The agents kept for the pinned version: each file's name and size, as Settings lists them (not checked again).
    pub fn downloaded(&self) -> Vec<(String, u64)> {
        let mut out: Vec<(String, u64)> = std::fs::read_dir(self.version_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let meta = e.metadata().ok().filter(|m| m.is_file())?;
                (!name.ends_with(".part")).then_some((name, meta.len()))
            })
            .collect();
        out.sort();
        out
    }

    /// Removes every kept agent, this version's and any other's. A download running finishes first.
    pub async fn remove_all(&self) -> std::io::Result<()> {
        let _one = self.busy.lock().await;
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The pinned agent's version (empty without pins): what its `--version` answers.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The SHA-256 this build carries for the asset; `None` when it has none (a build from source).
    pub fn pinned(&self, target: AgentTarget, format: AgentFormat) -> Option<&str> {
        self.pins.get(&asset_name(&self.version, target, format)?).map(String::as_str)
    }

    /// The agent's folder key on the remote: [`KEY_LEN`] digits of the `.xz` asset's pin (Windows': the `.gz` one's).
    pub fn key(&self, target: AgentTarget) -> Option<String> {
        self.pinned(target, target.formats()[0]).and_then(|p| p.get(..KEY_LEN)).map(str::to_string)
    }

    /// Why there's no agent for `target`: a build without pins isn't a release.
    pub fn missing(&self, target: AgentTarget) -> GbError {
        match self.pins.is_empty() {
            true => no_download(),
            false => GbError::new(
                GbErrorKind::InvalidInput,
                format!("GitVolt's remote agent {} has no build for {} machines", self.version, target.name()),
            ),
        }
    }

    /// The release download URL of the asset, under the agent's own tag (`agent/v0.1.0`: GitHub takes the slash as it
    /// is, and the forge's download check accepts it as part of the path).
    pub fn url(&self, asset: &str) -> String {
        format!("{}/{RELEASES_REPO}/releases/download/{TAG_PREFIX}{}/{asset}", self.web, self.version)
    }

    /// Whether the agent for `target` in `format` is here already: what `get` gives at once, without the network.
    pub fn cached(&self, target: AgentTarget, format: AgentFormat) -> bool {
        let (Some(name), Some(pin)) = (asset_name(&self.version, target, format), self.pinned(target, format)) else {
            return false;
        };
        checked(&self.version_dir().join(name), target, format, pin).is_some()
    }

    /// The agent for `target` in `format`: the cached file if it still has its pinned digest, else
    /// downloaded, checked and cached, while remote repositories are on.
    pub async fn get(&self, target: AgentTarget, format: AgentFormat) -> Result<AgentFile, GbError> {
        self.obtain(target, format, false, Arc::new(|_| {})).await
    }

    /// "Download and enable": both Linux agents (`.xz`), downloaded now (whether or not remote repositories are on
    /// yet), checked and cached. A remote without `xz`, or a Windows one, gets its `.gz` agent when it first connects.
    pub async fn fetch(&self, progress: FetchProgress) -> Result<Vec<AgentFile>, GbError> {
        if self.pins.is_empty() {
            return Err(no_download());
        }
        let mut got = Vec::new();
        for target in AgentTarget::LINUX {
            let progress = progress.clone();
            progress(target, 0);
            got.push(self.obtain(target, AgentFormat::Xz, true, Arc::new(move |n| progress(target, n))).await?);
        }
        Ok(got)
    }

    /// `asked`: the user asked for this download, so it runs even while remote repositories are off.
    async fn obtain(
        &self,
        target: AgentTarget,
        format: AgentFormat,
        asked: bool,
        progress: DownloadProgress,
    ) -> Result<AgentFile, GbError> {
        let (Some(name), Some(pin)) = (asset_name(&self.version, target, format), self.pinned(target, format)) else {
            return Err(no_download());
        };
        let pin = pin.to_string();
        let _one = self.busy.lock().await;
        let dir = self.version_dir();
        let path = dir.join(&name);
        if let Some(file) = checked(&path, target, format, &pin) {
            return Ok(file);
        }
        if !asked && !self.enabled() {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                "Remote repositories are off, so GitVolt downloads no agent: turn them on in Settings › Remote \
                 repositories",
            ));
        }
        let _ = std::fs::remove_file(&path);
        prepare(&dir).map_err(|e| {
            GbError::new(GbErrorKind::Io, format!("Couldn't prepare {} for the remote agent: {e}", dir.display()))
        })?;
        let part = dir.join(format!("{name}.part"));
        let got = self.source.download(&self.url(&name), &part, progress, Arc::new(AtomicBool::new(false))).await;
        if let Err(e) = got {
            let _ = std::fs::remove_file(&part);
            return Err(match e.kind {
                GbErrorKind::NotFound => GbError::new(
                    GbErrorKind::NotFound,
                    format!(
                        "GitVolt's remote agent {} has no release asset for {} ({name})",
                        self.version,
                        target.name()
                    ),
                ),
                kind => GbError::new(kind, format!("Couldn't download GitVolt's remote agent: {}", e.message)),
            });
        }
        let Some(file) = checked(&part, target, format, &pin) else {
            let _ = std::fs::remove_file(&part);
            return Err(GbError::other(format!(
                "The downloaded remote agent ({name}) doesn't have the SHA-256 this GitVolt carries for it, so \
                 GitVolt deleted it"
            )));
        };
        std::fs::rename(&part, &path).map_err(|e| {
            let _ = std::fs::remove_file(&part);
            GbError::new(GbErrorKind::Io, format!("Couldn't keep the remote agent in {}: {e}", dir.display()))
        })?;
        Ok(AgentFile { path, ..file })
    }

    /// After an app update that pins another agent version: that version's agents for what the previous ones had
    /// fetched, then the previous versions' folders removed. The app calls it at startup; it asks nothing of the network
    /// unless another version's folder exists. A build without pins, or with remote repositories off, only removes them.
    pub async fn refresh(&self) -> Result<Vec<AgentFile>, GbError> {
        let mut wanted = Vec::new();
        let mut old = Vec::new();
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == self.version || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            for file in std::fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                let file = file.file_name().to_string_lossy().into_owned();
                for target in AgentTarget::ALL {
                    for &format in target.formats() {
                        if asset_name(&name, target, format).as_deref() == Some(file.as_str())
                            && !wanted.contains(&(target, format))
                        {
                            wanted.push((target, format));
                        }
                    }
                }
            }
            old.push(entry.path());
        }
        let mut got = Vec::new();
        if !self.pins.is_empty() && self.enabled() {
            // A version pinned without the Windows agents has none to fetch.
            for (target, format) in wanted.into_iter().filter(|(t, f)| self.pinned(*t, *f).is_some()) {
                got.push(self.get(target, format).await?);
            }
        }
        for dir in old {
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(got)
    }
}

fn no_download() -> GbError {
    GbError::new(
        GbErrorKind::InvalidInput,
        "This build of GitVolt has no remote agent to download (it isn't a release): set GITVOLT_AGENT_BINARY to a \
         gitvolt-agent built for the remote",
    )
}

/// The file at `path` if its digest is `pin`.
fn checked(path: &Path, target: AgentTarget, format: AgentFormat, pin: &str) -> Option<AgentFile> {
    let size = std::fs::metadata(path).ok().filter(|m| m.is_file())?.len();
    let sha256 = sha256_file(path).ok().filter(|s| s.eq_ignore_ascii_case(pin))?;
    Some(AgentFile { target, format, path: path.to_path_buf(), size, sha256 })
}

fn prepare(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(parent) = dir.parent() {
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::ForgeFuture;
    use crate::updates::release::GhRelease;
    use std::sync::Mutex;

    fn sha(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Serves `files` by URL and counts the downloads.
    #[derive(Default)]
    struct Files {
        files: Mutex<HashMap<String, Vec<u8>>>,
        asked: Mutex<Vec<String>>,
    }

    impl UpdateSource for Files {
        fn releases(&self) -> ForgeFuture<'_, Vec<GhRelease>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn fetch<'a>(&'a self, _: &'a str) -> ForgeFuture<'a, Vec<u8>> {
            Box::pin(async { Err(GbError::other("not here")) })
        }
        fn download<'a>(
            &'a self,
            url: &'a str,
            dest: &'a Path,
            _: DownloadProgress,
            _: Arc<AtomicBool>,
        ) -> ForgeFuture<'a, u64> {
            self.asked.lock().unwrap().push(url.to_string());
            let body = self.files.lock().unwrap().get(url).cloned();
            Box::pin(async move {
                let body = body.ok_or_else(|| GbError::new(GbErrorKind::NotFound, "Not found"))?;
                std::fs::write(dest, &body).map_err(|e| GbError::other(e.to_string()))?;
                Ok(body.len() as u64)
            })
        }
    }

    const XZ: &[u8] = b"a fictional agent, xz'd";
    const GZ: &[u8] = b"a fictional agent, gzipped";

    fn pins(version: &str) -> String {
        format!(
            "{}  gitvolt-agent-{version}-linux-x86_64.xz\n{}  gitvolt-agent-{version}-linux-x86_64.gz\n",
            sha(XZ),
            sha(GZ)
        )
    }

    fn served(version: &str) -> Arc<Files> {
        let f = Files::default();
        let base = format!("https://github.example/GitVoltApp/gitvolt/releases/download/agent/v{version}");
        f.files.lock().unwrap().insert(format!("{base}/gitvolt-agent-{version}-linux-x86_64.xz"), XZ.to_vec());
        f.files.lock().unwrap().insert(format!("{base}/gitvolt-agent-{version}-linux-x86_64.gz"), GZ.to_vec());
        Arc::new(f)
    }

    /// With remote repositories on.
    fn downloads(files: &Arc<Files>, version: &str, pinned: Option<&str>, dir: &Path) -> AgentDownloads {
        let pins = pinned.map(|p| AgentPins::from_sums(version, p));
        let d = AgentDownloads::new(files.clone(), "https://github.example/", pins, dir.to_path_buf());
        d.set_enabled(true);
        d
    }

    /// The pins a build carries are read safely: a short, garbled or partial line is no pin, and never a panic.
    #[test]
    fn a_damaged_pin_line_is_no_pin() {
        let dir = tempfile::tempdir().unwrap();
        let files = served("2.1.0");
        let short = "abc  gitvolt-agent-2.1.0-linux-x86_64.xz\nnot a line\n\n  gitvolt-agent-2.1.0-linux-aarch64.xz\n";
        let d = downloads(&files, "2.1.0", Some(short), dir.path());
        assert_eq!((d.key(AgentTarget::LinuxX86_64), d.key(AgentTarget::LinuxAarch64)), (None, None));
        let mixed = format!("{short}{}", pins("2.1.0"));
        let d = downloads(&files, "2.1.0", Some(&mixed), dir.path());
        assert_eq!(d.key(AgentTarget::LinuxX86_64), Some(sha(XZ)[..KEY_LEN].to_string()));
    }

    #[tokio::test]
    async fn downloads_checks_and_keeps_the_pinned_agent() {
        let dir = tempfile::tempdir().unwrap();
        let files = served("2.1.0");
        let d = downloads(&files, "2.1.0", Some(&pins("2.1.0")), dir.path());
        assert_eq!(d.version(), "2.1.0");
        assert_eq!(d.key(AgentTarget::LinuxX86_64), Some(sha(XZ)[..KEY_LEN].to_string()));
        assert_eq!(d.key(AgentTarget::LinuxAarch64), None, "no pin, no agent");
        assert!(!d.cached(AgentTarget::LinuxX86_64, AgentFormat::Xz), "not downloaded yet");

        let f = d.get(AgentTarget::LinuxX86_64, AgentFormat::Xz).await.unwrap();
        assert!(d.cached(AgentTarget::LinuxX86_64, AgentFormat::Xz));
        assert_eq!(f.path, dir.path().join("2.1.0").join("gitvolt-agent-2.1.0-linux-x86_64.xz"));
        assert_eq!((f.size, f.sha256.as_str()), (XZ.len() as u64, sha(XZ).as_str()));
        assert_eq!(std::fs::read(&f.path).unwrap(), XZ);
        // Kept: asked again, it isn't downloaded again.
        assert_eq!(d.get(AgentTarget::LinuxX86_64, AgentFormat::Xz).await.unwrap(), f);
        assert_eq!(files.asked.lock().unwrap().len(), 1);
        // A cached file that changed is fetched again.
        std::fs::write(&f.path, b"tampered").unwrap();
        assert_eq!(d.get(AgentTarget::LinuxX86_64, AgentFormat::Xz).await.unwrap(), f);
        assert_eq!(files.asked.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_mismatch_a_missing_asset_and_a_build_without_pins_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let files = served("2.1.0");
        let wrong = pins("2.1.0").replace(&sha(GZ), &sha(b"another build"));
        let d = downloads(&files, "2.1.0", Some(&wrong), dir.path());
        let e = d.get(AgentTarget::LinuxX86_64, AgentFormat::Gzip).await.unwrap_err();
        assert!(e.message.contains("doesn't have the SHA-256 this GitVolt carries"), "{}", e.message);
        let left: Vec<_> = std::fs::read_dir(dir.path().join("2.1.0")).unwrap().collect();
        assert!(left.is_empty(), "nothing kept: {left:?}");

        files.files.lock().unwrap().clear();
        let e = d.get(AgentTarget::LinuxX86_64, AgentFormat::Xz).await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::NotFound);
        assert!(e.message.contains("agent 2.1.0 has no release asset for x86_64"), "{}", e.message);

        let dev = downloads(&files, "2.1.0", None, dir.path());
        assert_eq!(dev.key(AgentTarget::LinuxX86_64), None);
        let e = dev.get(AgentTarget::LinuxX86_64, AgentFormat::Xz).await.unwrap_err();
        assert!(e.message.contains("GITVOLT_AGENT_BINARY"), "{}", e.message);
        assert_eq!(files.asked.lock().unwrap().len(), 2, "a build without pins asks nothing");
        assert_eq!(dev.get(AgentTarget::LinuxX86_64, AgentFormat::Raw).await.unwrap_err().message, e.message);
    }

    #[tokio::test]
    async fn an_update_fetches_what_the_last_version_had_and_drops_it() {
        let dir = tempfile::tempdir().unwrap();
        let old = served("2.0.9");
        let before = downloads(&old, "2.0.9", Some(&pins("2.0.9")), dir.path());
        before.get(AgentTarget::LinuxX86_64, AgentFormat::Gzip).await.unwrap();

        let files = served("2.1.0");
        let after = downloads(&files, "2.1.0", Some(&pins("2.1.0")), dir.path());
        let got = after.refresh().await.unwrap();
        assert_eq!(
            got.iter().map(|f| (f.target, f.format)).collect::<Vec<_>>(),
            [(AgentTarget::LinuxX86_64, AgentFormat::Gzip)]
        );
        assert!(!dir.path().join("2.0.9").exists());
        assert!(dir.path().join("2.1.0").join("gitvolt-agent-2.1.0-linux-x86_64.gz").is_file());
        // Nothing older: nothing asked.
        let asked = files.asked.lock().unwrap().len();
        assert!(after.refresh().await.unwrap().is_empty());
        assert_eq!(files.asked.lock().unwrap().len(), asked);
    }

    /// Off (the default), nothing is downloaded by itself: not by a connection, not after an update. A kept agent is
    /// still used, and "Download and enable" (`fetch`) downloads both architectures' with its progress.
    #[tokio::test]
    async fn off_nothing_downloads_but_download_and_enable() {
        let dir = tempfile::tempdir().unwrap();
        let files = served("2.1.0");
        let both = format!("{}{}  gitvolt-agent-2.1.0-linux-aarch64.xz\n", pins("2.1.0"), sha(GZ));
        let base = "https://github.example/GitVoltApp/gitvolt/releases/download/agent/v2.1.0";
        files.files.lock().unwrap().insert(format!("{base}/gitvolt-agent-2.1.0-linux-aarch64.xz"), GZ.to_vec());
        let pinned = Some(AgentPins::from_sums("2.1.0", &both));
        let d = AgentDownloads::new(files.clone(), "https://github.example/", pinned, dir.path().into());
        assert!(!d.enabled() && d.has_pins());
        let e = d.get(AgentTarget::LinuxX86_64, AgentFormat::Xz).await.unwrap_err();
        assert!(e.message.contains("Remote repositories are off"), "{}", e.message);
        std::fs::create_dir_all(dir.path().join("2.0.9")).unwrap();
        std::fs::write(dir.path().join("2.0.9").join("gitvolt-agent-2.0.9-linux-x86_64.xz"), XZ).unwrap();
        assert!(d.refresh().await.unwrap().is_empty());
        assert!(!dir.path().join("2.0.9").exists(), "an older version's agents still go");
        assert!(files.asked.lock().unwrap().is_empty(), "nothing asked");
        assert!(d.downloaded().is_empty());

        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let got = d.fetch(Arc::new(move |target, _| s.lock().unwrap().push(target))).await.unwrap();
        assert_eq!(got.iter().map(|f| f.target).collect::<Vec<_>>(), AgentTarget::LINUX);
        assert!(seen.lock().unwrap().contains(&AgentTarget::LinuxAarch64));
        assert_eq!(
            d.downloaded(),
            [
                ("gitvolt-agent-2.1.0-linux-aarch64.xz".to_string(), GZ.len() as u64),
                ("gitvolt-agent-2.1.0-linux-x86_64.xz".to_string(), XZ.len() as u64)
            ]
        );
        // Kept, it's used while off; another format isn't downloaded.
        assert!(d.get(AgentTarget::LinuxX86_64, AgentFormat::Xz).await.is_ok());
        assert!(d.get(AgentTarget::LinuxX86_64, AgentFormat::Gzip).await.is_err());
        assert_eq!(files.asked.lock().unwrap().len(), 2);

        d.remove_all().await.unwrap();
        assert!(!dir.path().exists() && d.downloaded().is_empty());
        d.remove_all().await.unwrap();
        let dev = AgentDownloads::new(files.clone(), "https://github.example/", None, dir.path().into());
        assert!(!dev.has_pins());
        assert!(dev.fetch(Arc::new(|_, _| {})).await.unwrap_err().message.contains("GITVOLT_AGENT_BINARY"));
    }

    fn pins_json(version: &str, digest: &str) -> String {
        let names = ["x86_64.xz", "x86_64.gz", "aarch64.xz", "aarch64.gz"]
            .map(|n| format!("\"gitvolt-agent-{version}-linux-{n}\": \"{digest}\""));
        format!("{{\"version\": \"{version}\", \"sha256\": {{{}}}}}", names.join(", "))
    }

    /// `packaging/agent.json`: the version and four digests are read; a placeholder, a missing or extra asset, another
    /// version's assets or a tag for a version are refused, a placeholder saying how to pin.
    #[test]
    fn the_pins_file_is_read_strictly() {
        let good = AgentPins::parse(&pins_json("0.1.0", &sha(XZ).to_ascii_uppercase())).unwrap();
        assert_eq!(good.version, "0.1.0");
        assert_eq!(good.sha256.len(), 4);
        assert_eq!(good.sha256["gitvolt-agent-0.1.0-linux-aarch64.gz"], sha(XZ));

        let e = AgentPins::parse(&pins_json("0.1.0", "PLACEHOLDER: run `just pin-agent 0.1.0`")).unwrap_err();
        assert!(e.contains("placeholder digests") && e.contains("just pin-agent 0.1.0"), "{e}");
        let short = pins_json("0.1.0", &sha(XZ)).replacen(", \"gitvolt-agent-0.1.0-linux-x86_64.gz\"", ", \"x\"", 1);
        assert!(AgentPins::parse(&short).unwrap_err().contains("not agent 0.1.0's assets"));
        let other = pins_json("0.1.0", &sha(XZ)).replacen("\"version\": \"0.1.0\"", "\"version\": \"0.2.0\"", 1);
        assert!(AgentPins::parse(&other).unwrap_err().contains("not agent 0.2.0's assets"));
        for version in ["v0.1.0", "0.1", "0.1.0+202612180900.abc1234", "../0.1.0"] {
            let e = AgentPins::parse(&pins_json(version, &sha(XZ))).unwrap_err();
            assert!(e.contains("isn't a plain agent version"), "{version}: {e}");
        }
        assert!(AgentPins::parse("not json").unwrap_err().contains("isn't the agent's pins"));
    }

    /// From 0.2.0 both Windows agents too (`.gz`), or neither: Windows is offered only when they're pinned.
    #[test]
    fn the_windows_agents_are_pinned_together_or_not_at_all() {
        let linux = pins_json("0.2.0", &sha(XZ));
        let with = |names: &[&str]| {
            let more = names.iter().map(|n| format!(", \"gitvolt-agent-0.2.0-windows-{n}\": \"{}\"", sha(GZ)));
            linux.replacen("}}", &format!("{}}}}}", more.collect::<String>()), 1)
        };
        let both = AgentPins::parse(&with(&["x86_64.gz", "aarch64.gz"])).unwrap();
        assert_eq!(both.sha256.len(), 6);
        for some in [&["x86_64.gz"][..], &["x86_64.gz", "aarch64.xz"], &["x86_64.gz", "aarch64.gz", "x86_64.xz"]] {
            assert!(AgentPins::parse(&with(some)).is_err(), "{some:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let new = |pins| AgentDownloads::new(served("0.2.0"), "https://github.example/", Some(pins), dir.path().into());
        let keys = |d: &AgentDownloads| AgentTarget::WINDOWS.map(|t| d.key(t));
        assert_eq!(keys(&new(both)), [(); 2].map(|_| Some(sha(GZ)[..KEY_LEN].to_string())), "keyed by the .gz");
        assert_eq!(keys(&new(AgentPins::parse(&linux).unwrap())), [None, None]);
    }

    #[test]
    fn a_target_is_named_as_the_bootstraps_and_the_assets_say() {
        assert_eq!(AgentTarget::parse("x86_64"), Some(AgentTarget::LinuxX86_64));
        assert_eq!(AgentTarget::parse("windows-aarch64"), Some(AgentTarget::WindowsAarch64));
        assert_eq!(AgentTarget::parse("linux-x86_64"), None);
        assert_eq!(AgentTarget::parse("riscv64"), None);
        assert_eq!(
            asset_name("0.2.0", AgentTarget::WindowsX86_64, AgentFormat::Gzip).unwrap(),
            "gitvolt-agent-0.2.0-windows-x86_64.gz"
        );
    }

    /// The committed file is the pins' shape: real digests, or the placeholders a release refuses.
    #[test]
    fn the_committed_pins_file_is_pinned_or_says_how() {
        match AgentPins::parse(PINS_JSON) {
            Ok(p) => assert!(p.version.starts_with(|c: char| c.is_ascii_digit()), "{p:?}"),
            Err(e) => assert!(e.contains("placeholder digests"), "{e}"),
        }
    }

    /// The agent comes from its own release line's tag, and its cache folder is the agent's version, whatever the app's.
    #[test]
    fn downloads_come_from_the_agent_tag_and_are_kept_by_agent_version() {
        let dir = tempfile::tempdir().unwrap();
        let d = downloads(&served("0.1.0"), "0.1.0", Some(&pins("0.1.0")), dir.path());
        assert_eq!(
            d.url("gitvolt-agent-0.1.0-linux-x86_64.xz"),
            "https://github.example/GitVoltApp/gitvolt/releases/download/agent/v0.1.0/gitvolt-agent-0.1.0-linux-x86_64.xz"
        );
        assert_eq!(d.version_dir(), dir.path().join("0.1.0"));
    }
}

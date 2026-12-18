//! The single command surface shared by the Tauri app and the test harness.

use crate::askpass::AskpassServer;
use crate::avatar::AvatarProvider;
use crate::error::{GbError, GbErrorKind};
use crate::events::{AppEvent, EventBus};
use crate::git::GitCli;
use crate::links::UrlOpener;
use crate::log::CommandLog;
use crate::openers::chooser::Chooser;
use crate::openers::default_app::DefaultApp;
use crate::openers::folder_picker::FolderPicker;
use crate::openers::{Launcher, Opener};
use crate::ops::OpRegistry;
use crate::scan::ScannedRepo;
use crate::settings::SettingsStore;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OnceCell, broadcast};

mod app;
mod facts;
mod forge;
mod openers;
mod reads;
mod reply;
mod repos;
mod request;
mod request_log;
mod router;
mod writes;

pub use facts::{FactsAsk, RepoFacts};
pub use forge::forge_project_key;
pub use reads::GraphAnswer;
pub use reply::{AnyJson, Bytes, Reply};
pub(crate) use repos::{FileStamp, RepoHandle, config_stamp, file_stamp, odb_nearly_full, open_options};
pub use request::Request;
use request_log::name_in;

/// Decides whether a write may touch a repository, given its canonical common
/// dir. The app has none; the harness allows fixture repositories only (`fixture_guard`).
pub type WriteGuard = Arc<dyn Fn(&Path) -> Result<(), GbError> + Send + Sync>;

/// A signature check that runs once for everyone asking meanwhile (`Api::signing`).
pub(crate) type SigningRead = futures_util::future::Shared<
    futures_util::future::BoxFuture<'static, Result<crate::payload::SignaturePayload, GbError>>,
>;

/// The harness's refusal (verbatim).
pub const FIXTURE_ONLY: &str = "writes are limited to fixture repositories";

/// A profile's id, its network settings and where its proxy password is (`Api::apply_network`).
pub(crate) type NetworkApplied = (String, crate::network::NetworkSettings, Option<crate::forge::TokenStorage>);

pub struct Api {
    pub(crate) cli: GitCli,
    /// Every request but the Debug tools' own (the Debug → Requests tab).
    pub(crate) requests: Arc<crate::log::RequestLog>,
    pub(crate) launch_repo: Option<String>,
    pub(crate) repos: Mutex<HashMap<u32, Arc<RepoHandle>>>,
    pub(crate) next_id: AtomicU32,
    /// git's version, checked (and cached) by the first `openRepo` (or `appInfo`).
    pub(crate) version: OnceCell<(u32, u32, u32)>,
    /// git-lfs's version for the session (`None` inside: not installed), read by the first
    /// `lfsStatus` and again only when one asks to `recheck`. An async lock held across the
    /// read: the tabs opening at startup all ask at once, and wait for one `git lfs version`.
    pub(crate) lfs_version: tokio::sync::Mutex<Option<Option<String>>>,
    /// Signature verdicts per (git directory, commit id): a settled one for the
    /// session, an unknown key or untrusted one briefly and only while the config files are
    /// unchanged (`signature::SignatureCache`).
    pub(crate) signatures: Mutex<crate::signature::SignatureCache>,
    /// The signature checks running, by the same key: one for everyone who asks meanwhile
    /// (the details panel and the graph's signature column ask for the same commit at once).
    pub(crate) signing: Mutex<HashMap<(PathBuf, gix::ObjectId), SigningRead>>,
    /// The open File Histories' `git log --follow` walks, between pages.
    pub(crate) history_walks: crate::history::HistoryWalks,
    pub(crate) avatars: Option<Arc<dyn AvatarProvider>>,
    /// Forge accounts and providers. `None` (most tests): the account list is
    /// empty and the other forge requests refuse.
    pub(crate) forge: Option<Arc<crate::forge::hub::ForgeHub>>,
    pub(crate) url_opener: Option<UrlOpener>,
    pub(crate) openers: Option<Arc<OpenerSource>>,
    /// "Other…": the system's Open With chooser; listed only when set.
    pub(crate) chooser: Option<Chooser>,
    /// "Open in default app": the file's own handler; listed only when set.
    pub(crate) default_app: Option<DefaultApp>,
    /// How long a detection answers `listOpeners` before the next one re-detects (the menu asks
    /// each time it opens, so a newly installed editor shows up without a restart).
    pub(crate) opener_refresh: Duration,
    /// Old versions' read-only copies.
    pub(crate) open_cache: Option<PathBuf>,
    /// Lists the installed font families (`fonts::system_families`; the harness's is fixed).
    pub(crate) font_source: Arc<dyn Fn() -> Vec<crate::fonts::FontFamily> + Send + Sync>,
    /// `fontFamilies`' list for the session, until a `refresh`. The lock is held while listing,
    /// so requests that arrive meanwhile wait for the one listing instead of starting their own.
    pub(crate) font_families: tokio::sync::Mutex<Option<Arc<Vec<crate::fonts::FontFamily>>>>,
    /// Backend → frontend events, forwarded by the app and the harness.
    pub(crate) bus: EventBus,
    /// Settings and profiles; in memory unless `with_store` gives it a directory.
    pub(crate) store: Arc<SettingsStore>,
    /// The network settings last made active (`apply_network`), and the lock one apply holds.
    pub(crate) network_seen: Mutex<Option<NetworkApplied>>,
    pub(crate) network_applied: tokio::sync::Mutex<()>,
    /// Running network operations (fetch, clone): ids, cancellation, may they prompt.
    pub(crate) ops: Arc<OpRegistry>,
    /// The per-session askpass socket, once `start_askpass` ran.
    pub(crate) askpass: std::sync::OnceLock<Arc<AskpassServer>>,
    /// The remotes this session switched to SSH from a credential prompt, with the URL each
    /// replaced (`write::remotes::SwitchRemoteUrl`).
    pub(crate) ssh_switched: Mutex<crate::write::remotes::SshSwitched>,
    /// The system folder picker; `pickFolder` answers `null` without one.
    pub(crate) folder_picker: Option<FolderPicker>,
    /// The user's home, for the suggested repos folder (`~/repos`).
    pub(crate) home: Option<PathBuf>,
    /// `scanRepos` results per root, until a `refresh`.
    pub(crate) scans: Mutex<HashMap<String, Vec<ScannedRepo>>>,
    /// The live file watchers by repo id: only the active tab's.
    pub(crate) watchers: Mutex<HashMap<u32, crate::watch::RepoWatcher>>,
    /// The session's repositories, their ids and the tabs holding them (`repo_holds.rs`).
    pub(crate) holds: crate::repo_holds::RepoHolds,
    /// The file-logging handle (`None` in the harness and in tests).
    pub(crate) log: Option<crate::logging::LogHandle>,
    /// The runtime versions shown in diagnostics.
    pub(crate) runtime_info: String,
    /// Paths later launches forwarded (`request_open`), until `takeOpenRequests` takes them.
    pub(crate) open_requests: Mutex<Vec<String>>,
    /// Asked before every write; `None` (the app) allows all.
    pub(crate) write_guard: Option<WriteGuard>,
    /// Each repository's write lock and action queue, by canonical common dir: shared by every
    /// handle (worktree tab) of it. An idle one goes when its repository is let go
    /// (`repo_holds.rs`).
    pub(crate) write_locks: Mutex<HashMap<PathBuf, Arc<crate::write::queue::RepoWrites>>>,
    /// Each repository's remotes' tags, as the last fetch listed them (`remote_tags.rs`).
    pub(crate) remote_tags: crate::remote_tags::RemoteTags,
    /// Each worktree's submodules as the sidebar last listed them (`repoChanged`'s `submodules`).
    pub(crate) submodules: Arc<crate::submodules::Seen>,
    /// GitVolt's data dir: the journal and temp index files. A private temp dir
    /// unless `with_data_dir` (only the app passes `paths::data_dir()`).
    pub(crate) data_dir: PathBuf,
    data_tmp: Option<tempfile::TempDir>,
    pub(crate) clock: crate::journal::Clock,
    /// The staging undo logs, in memory: a restart clears them.
    pub(crate) staging: crate::journal::staging::StagingLogs,
    /// The repositories (canonical common dirs) whose journals this process has recovered
    /// pending entries in: once, at the first open.
    pub(crate) recovered: Mutex<std::collections::HashSet<PathBuf>>,
    /// This instance's journal owner lock (`<data>/owners/`), taken at its first journaled
    /// write and held for the `Api`'s life.
    owner: Mutex<Option<crate::journal::OwnerLock>>,
    /// The hard limit on one autostash step; tests shorten it.
    pub(crate) autostash_timeout: Duration,
    /// This build's version, with a local build's `+<stamp>.<sha>` (`with_app_version`).
    pub(crate) app_version: String,
    /// How this GitVolt was installed (`with_install_kind`).
    pub(crate) install_kind: crate::updates::install::InstallKind,
    /// The update check, download and install (`with_updates`); `None`: updates refuse.
    pub(crate) updates: Option<Arc<crate::updates::Updates>>,
    /// The remote agent's core (`as_remote_agent`): the desktop's requests are refused.
    pub(crate) remote_agent: bool,
    /// The profile's account emails as the app sent them (`set_account_emails`): the remote agent
    /// has no forge accounts of its own to read them from. `None`: the profile's.
    pub(crate) account_emails: Mutex<Option<Vec<String>>>,
    /// The facts of repositories the app knows that aren't open here (a remote agent's), by the app's id for them
    /// (`set_repo_facts`): what the forge's requests on them read.
    pub(crate) repo_facts: Mutex<HashMap<u32, Arc<dyn RepoFacts>>>,
}

/// The most forwarded paths kept for a UI that never takes them (the oldest go first).
const MAX_OPEN_REQUESTS: usize = 64;

/// "Open in…": how to find the openers and how to launch one (the app spawns; the harness and
/// tests record). `found` is the last successful detection and when it ran: a failed one (a
/// panic) is never cached, so the next call retries. The lock is held only to read or store it,
/// never while detecting; `refreshing` keeps one background re-detection at a time.
pub(crate) struct OpenerSource {
    detect: Arc<dyn Fn() -> Vec<Opener> + Send + Sync>,
    launcher: Launcher,
    found: Mutex<Option<(Instant, Arc<Vec<Opener>>)>>,
    refreshing: std::sync::atomic::AtomicBool,
    /// Held while a caller with no cached list detects: the tabs opening at startup all ask at
    /// once, and the rest wait for that one detection instead of each running their own.
    detecting: tokio::sync::Mutex<()>,
}

impl OpenerSource {
    /// Detects now, on the blocking pool, and caches the result.
    async fn detect_now(&self) -> Result<Arc<Vec<Opener>>, GbError> {
        let detect = self.detect.clone();
        let list = Arc::new(
            tokio::task::spawn_blocking(move || detect())
                .await
                .map_err(|e| GbError::other(format!("couldn't look for editors: {e}")))?,
        );
        *self.found.lock().expect("openers poisoned") = Some((Instant::now(), list.clone()));
        Ok(list)
    }
}

/// Signature statuses kept per process; past this the least recently used goes.
const SIGNATURE_CACHE_MAX: usize = 4096;

/// `opener_refresh` unless changed.
const OPENER_REFRESH: Duration = Duration::from_secs(30);

/// The request log keeps the last so many requests (the command log keeps 1000 commands too).
const REQUEST_LOG_CAPACITY: usize = 1000;
fn to_json<T: serde::Serialize>(v: T) -> Result<serde_json::Value, GbError> {
    serde_json::to_value(v).map_err(|e| GbError::other(format!("serialize: {e}")))
}

/// A request this core doesn't serve: the remote agent's answer to one of the desktop's
/// (`Request::desktop_only`).
fn not_served(req: &Request) -> GbError {
    let name = name_in(&format!("{req:?}"));
    let mut chars = name.chars();
    let method = chars.next().map(|c| c.to_ascii_lowercase().to_string() + chars.as_str()).unwrap_or_default();
    GbError::new(GbErrorKind::InvalidInput, format!("{method} isn't served by the remote agent: it runs in the app"))
}

pub async fn catch_panics<F, T>(method: &str, fut: F) -> Result<T, GbError>
where
    F: std::future::Future<Output = Result<T, GbError>>,
{
    use futures_util::FutureExt;
    match std::panic::AssertUnwindSafe(fut).catch_unwind().await {
        Ok(result) => result,
        Err(payload) => {
            let msg = crate::redact::redact(&crate::logging::panic_text(payload.as_ref()));
            tracing::error!(target: "gitvolt_core::api", method, "request panicked: {msg}");
            Err(GbError::other(format!("Internal error in {method}: {msg}")))
        }
    }
}

/// Runs gix work on the blocking pool. A `gix::Repository` is `!Sync`, so it must never be held
/// across an `.await` in `dispatch` (whose future has to be `Send`).
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, GbError> + Send + 'static,
) -> Result<T, GbError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| GbError::other(format!("task failed: {e}")))?
}

impl Api {
    pub fn new(cli: GitCli, launch_repo: Option<String>) -> Self {
        // A test or a harness that forgets `with_data_dir` never touches the user's data dir. No
        // writable temp dir (the app, which replaces it anyway, must not panic): a per-process one.
        let data_tmp = tempfile::tempdir().ok();
        let data_dir = data_tmp
            .as_ref()
            .map(|t| t.path().to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir().join(format!("gitvolt-data-{}", std::process::id())));
        Self {
            cli,
            requests: Arc::new(crate::log::RequestLog::new(REQUEST_LOG_CAPACITY)),
            launch_repo: launch_repo.filter(|p| !p.is_empty()),
            staging: Default::default(),
            repos: Mutex::new(HashMap::new()),
            next_id: AtomicU32::new(1),
            version: OnceCell::new(),
            lfs_version: tokio::sync::Mutex::new(None),
            signatures: Mutex::new(crate::signature::SignatureCache::new(SIGNATURE_CACHE_MAX)),
            signing: Mutex::default(),
            history_walks: Default::default(),
            avatars: None,
            forge: None,
            url_opener: None,
            openers: None,
            chooser: None,
            default_app: None,
            opener_refresh: OPENER_REFRESH,
            open_cache: None,
            #[cfg(feature = "desktop")]
            font_source: Arc::new(crate::fonts::system_families),
            #[cfg(not(feature = "desktop"))]
            font_source: Arc::new(Vec::new),
            font_families: tokio::sync::Mutex::new(None),
            bus: EventBus::new(),
            store: SettingsStore::in_memory(),
            network_seen: Mutex::new(None),
            network_applied: tokio::sync::Mutex::new(()),
            ops: Arc::new(OpRegistry::default()),
            askpass: std::sync::OnceLock::new(),
            ssh_switched: Mutex::default(),
            folder_picker: None,
            home: crate::paths::home_dir(),
            scans: Mutex::new(HashMap::new()),
            watchers: Mutex::new(HashMap::new()),
            holds: Default::default(),
            log: None,
            runtime_info: "harness".into(),
            open_requests: Mutex::new(Vec::new()),
            write_guard: None,
            write_locks: Mutex::new(HashMap::new()),
            remote_tags: Default::default(),
            submodules: Default::default(),
            data_dir,
            data_tmp,
            clock: crate::journal::system_clock(),
            recovered: Mutex::default(),
            owner: Mutex::new(None),
            autostash_timeout: crate::journal::autostash::AUTOSTASH_TIMEOUT,
            app_version: env!("CARGO_PKG_VERSION").into(),
            install_kind: crate::updates::install::InstallKind::Unpackaged,
            updates: None,
            remote_agent: false,
            account_emails: Mutex::new(None),
            repo_facts: Mutex::new(HashMap::new()),
        }
    }

    /// The core of the remote agent (`gitvolt-agent`): the requests only the desktop app serves
    /// (`Request::desktop_only`) are refused, whatever features this build has.
    pub fn as_remote_agent(mut self) -> Self {
        self.remote_agent = true;
        self
    }

    /// The emails that say which branches are the user's, beside the repository's own
    /// (`me.rs`): what the app's profile has, sent to the remote agent. `None`: the profile's.
    pub fn set_account_emails(&self, emails: Option<Vec<String>>) {
        *self.account_emails.lock().expect("account emails poisoned") = emails;
    }

    /// The build's own version (`GITVOLT_BUILD_VERSION`: `0.2.0+202610072046.d1d4d7d` for a
    /// local package build); `Cargo.toml`'s otherwise. Before `with_updates`, which compares it.
    pub fn with_app_version(mut self, version: impl Into<String>) -> Self {
        self.app_version = version.into();
        self
    }

    /// How this GitVolt was installed (`updates::install::detect_install_kind`).
    pub fn with_install_kind(mut self, kind: crate::updates::install::InstallKind) -> Self {
        self.install_kind = kind;
        self
    }

    /// Updates from GitHub Releases, for `cfg.kind` (also the install kind About shows).
    pub fn with_updates(mut self, cfg: crate::updates::UpdateConfig) -> Self {
        self.install_kind = cfg.kind;
        self.updates = Some(Arc::new(crate::updates::Updates::new(cfg, &self.app_version, self.bus.clone())));
        self
    }

    /// The app's data folder (`with_data_dir`; a temp one in tests).
    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    pub fn with_data_dir(mut self, dir: PathBuf) -> Self {
        if let Some(hub) = &self.forge {
            hub.set_cache_dir(dir.join("forge-cache"));
        }
        self.data_dir = dir;
        self.data_tmp = None;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_autostash_timeout(mut self, limit: Duration) -> Self {
        self.autostash_timeout = limit;
        self
    }

    pub fn with_clock(mut self, clock: crate::journal::Clock) -> Self {
        self.clock = clock;
        self
    }

    pub(crate) fn now(&self) -> i64 {
        (self.clock)()
    }

    /// `<data>/tmp`, 0700: temp index files and trace2 files.
    pub(crate) fn tmp_dir(&self) -> Result<PathBuf, GbError> {
        if let Some(parent) = self.data_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::paths::private_dir(&self.data_dir)?;
        Ok(crate::paths::private_dir(&self.data_dir.join("tmp"))?)
    }

    pub fn with_write_guard(mut self, guard: WriteGuard) -> Self {
        self.write_guard = Some(guard);
        self
    }

    pub fn with_folder_picker(mut self, picker: FolderPicker) -> Self {
        self.folder_picker = Some(picker);
        self
    }

    /// The home `suggestReposFolder` looks in (the user's own unless changed; the harness's is
    /// a temp dir).
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    pub fn ops(&self) -> &Arc<OpRegistry> {
        &self.ops
    }

    pub fn askpass(&self) -> Option<&Arc<AskpassServer>> {
        self.askpass.get()
    }

    pub fn with_store(mut self, store: Arc<SettingsStore>) -> Self {
        self.store = store;
        self.apply_profile_git_config();
        self
    }

    pub fn store(&self) -> &Arc<SettingsStore> {
        &self.store
    }

    pub fn with_avatars(mut self, provider: Arc<dyn AvatarProvider>) -> Self {
        self.avatars = Some(provider);
        self
    }

    /// The forge connector and token store (gitvolt-forge's `Forge` and `SystemTokenStore` in
    /// the app; the fake forge's and a temp file in the harness).
    pub fn with_forge(
        mut self,
        connector: Arc<dyn crate::forge::ForgeConnector>,
        tokens: Arc<dyn crate::forge::TokenStore>,
    ) -> Self {
        let hub = crate::forge::hub::ForgeHub::new(connector, tokens, self.clock.clone());
        // The MR/PR cache across restarts, in the data dir: `with_data_dir` moves it.
        hub.set_cache_dir(self.data_dir.join("forge-cache"));
        self.forge = Some(Arc::new(hub));
        self
    }

    pub fn with_url_opener(mut self, opener: UrlOpener) -> Self {
        self.url_opener = Some(opener);
        self
    }

    /// Where `fontFamilies` gets its list (the harness: a fixed one, so tests don't depend on the
    /// machine's fonts).
    pub fn with_font_source(mut self, source: Arc<dyn Fn() -> Vec<crate::fonts::FontFamily> + Send + Sync>) -> Self {
        self.font_source = source;
        self
    }

    pub fn with_openers(mut self, detect: Arc<dyn Fn() -> Vec<Opener> + Send + Sync>, launcher: Launcher) -> Self {
        self.openers = Some(Arc::new(OpenerSource {
            detect,
            launcher,
            found: Mutex::new(None),
            refreshing: std::sync::atomic::AtomicBool::new(false),
            detecting: tokio::sync::Mutex::new(()),
        }));
        self
    }

    pub fn with_chooser(mut self, chooser: Chooser) -> Self {
        self.chooser = Some(chooser);
        self
    }

    pub fn with_default_app(mut self, default_app: DefaultApp) -> Self {
        self.default_app = Some(default_app);
        self
    }

    /// Where "Open in…" writes old versions (the app's `~/.cache/gitvolt/open`). Without one,
    /// only working-tree files can be opened.
    pub fn with_open_cache(mut self, dir: PathBuf) -> Self {
        self.open_cache = Some(dir);
        self
    }

    pub fn with_opener_refresh(mut self, every: Duration) -> Self {
        self.opener_refresh = every;
        self
    }

    pub fn events(&self) -> &EventBus {
        &self.bus
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.bus.subscribe()
    }

    pub fn command_log(&self) -> &Arc<CommandLog> {
        self.cli.log()
    }

    pub fn with_log_handle(mut self, handle: crate::logging::LogHandle) -> Self {
        self.log = Some(handle);
        self
    }

    pub fn with_runtime_info(mut self, info: impl Into<String>) -> Self {
        self.runtime_info = info.into();
        self
    }

    /// A JSON request's reply (`call`, for one whose reply is bytes, is refused).
    pub async fn dispatch(&self, req: Request) -> Result<serde_json::Value, GbError> {
        match self.call(req).await? {
            Reply::Json(v) => Ok(v),
            Reply::Bytes(_) => Err(GbError::new(GbErrorKind::InvalidInput, "this request's reply is bytes, not JSON")),
        }
    }

    /// Every request, with panics turned into `GbError::Other`; the panic hook
    /// (logging::install_panic_hook) has already logged it with a backtrace.
    pub async fn call(&self, req: Request) -> Result<Reply, GbError> {
        let debug = format!("{req:?}");
        let method = name_in(&debug);
        let write = req.is_write();
        // The Debug tools' own traffic (the logs' 1 s polls, the log file's line per action) would
        // drown the request log.
        let record = !matches!(req, Request::CommandLog | Request::RequestLog | Request::LogFrontend { .. });
        let started = Instant::now();
        let started_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        // Boxed: `dispatch_inner` holds every request's future, so inline it would make each
        // caller's future (a Tauri command's, a test's) as large as the largest request's.
        let (res, commands) =
            crate::log::with_command_scope(catch_panics(&method, Box::pin(self.call_inner(req)))).await;
        if record {
            self.record_request(&method, &debug, started, started_ms, &res, commands);
        }
        // A failed write is logged (the UI's log only says its menu row ran).
        if write && let Err(e) = &res {
            self.log_write_failure(&method, &debug, e);
        }
        res
    }

    /// The request log: the ring the Debug modal's Requests tab reads.
    pub fn request_log(&self) -> &Arc<crate::log::RequestLog> {
        &self.requests
    }
}

#[cfg(test)]
mod tests;

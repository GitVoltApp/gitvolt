//! GitVolt on GPUI: the core, drawn natively. Run from `target/`, it keeps its data apart from an installed GitVolt's, in
//! `gitvolt-gpui` folders; its packages (`GITVOLT_PACKAGED`) install it as GitVolt itself.
//!
//! `gitvolt-gpui [path]`, or `GITVOLT_OPEN=<path>`, opens a repository.
#![recursion_limit = "256"]
// No console window beside it on Windows; a debug build keeps one for its logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod app;
mod audio;
mod avatars;
mod backend;
mod bench;
mod bordered;
mod chrome;
mod commands;
mod commit_box;
mod delimited;
mod details;
mod diff;
mod feedback;
mod filecolours;
mod find;
mod forge;
mod format;
mod gitflow;
mod glyphs;
mod goto;
mod graph;
mod history;
mod icons;
mod inline;
mod irebase;
mod layout;
mod lfs;
mod lightbox;
mod local_storage;
mod mac_menu_bar;
mod manage;
mod md;
mod media;
mod menus;
mod merge;
mod metrics;
mod model;
mod nav;
mod open;
mod open_in;
mod ops;
mod os_path;
mod page_export;
mod palette;
mod pdf;
mod presets;
mod profiles;
mod reads;
mod refs;
mod selection;
mod settings;
mod shortcuts;
mod sidebar;
mod spell;
mod stacks;
mod submodules;
mod svg;
mod sync;
mod table;
mod tabs;
mod theme;
mod ui;
mod updates;
#[cfg(test)]
mod visual;
mod whats_new;
mod wip;
mod worker;
mod write;
mod zoom;

use app::GitVolt;
use gitvolt_core::api::Api;
use gitvolt_core::avatar::AvatarProvider;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::ForgeFuture;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use gitvolt_core::openers::chooser::system_chooser;
use gitvolt_core::openers::default_app::system_default_app;
use gitvolt_core::openers::{ChildEnvHook, detect_system, launcher};
use gitvolt_core::shellenv::ShellEnv;
use gitvolt_core::updates::install::InstallKind;
use gitvolt_core::updates::release::GhRelease;
use gitvolt_core::updates::{DownloadProgress, SystemRunner, UpdateConfig, UpdateSource};
use gitvolt_forge::gravatar::{DEFAULT_BASE_URL, Gravatar};
use gpui::*;
use std::borrow::Cow;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// GPUI opens a window in a task of its own: a test's window, once that task has run.
#[cfg(test)]
pub(crate) trait Opened<V> {
    fn opened(self, cx: &TestAppContext) -> WindowHandle<V>;
}

#[cfg(test)]
impl<V: 'static> Opened<V> for Task<anyhow::Result<WindowHandle<V>>> {
    fn opened(self, cx: &TestAppContext) -> WindowHandle<V> {
        cx.foreground_executor().block_test(self).unwrap()
    }
}

/// The window's root: the app, cached, so a frame of what turns over it (`ui::spin`) doesn't lay it out and paint it again.
struct Root {
    app: Entity<GitVolt>,
    layer: Entity<ui::spin::SpinLayer>,
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        glyphs::follow(window, cx);
        let mut full = StyleRefinement::default();
        full.size.width = Some(relative(1.).into());
        full.size.height = Some(relative(1.).into());
        div().size_full().relative().child(AnyView::from(self.app.clone()).cached(full)).child(self.layer.clone())
    }
}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(icons::load(path).map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// What `system-ui` is here (the web UI's `--font-ui`), as Chromium finds it; where it isn't installed, the bundled UI font
/// draws (`glyphs::UI_FONT`).
fn ui_font() -> SharedString {
    settings::fonts::system_ui().map_or(".SystemUIFont".into(), SharedString::from)
}

/// Built for GitVolt's packages (`GITVOLT_PACKAGED` set when it's compiled: `just package`, the release workflow): this
/// build is GitVolt itself, and replaces 1.x in place, so it takes 1.x's folders, keyring service, single instance and
/// window class, and updates itself from GitVolt's releases.
const PACKAGED: bool = option_env!("GITVOLT_PACKAGED").is_some();
/// The side-by-side preview package (`GITVOLT_PREVIEW_ID` set when it's compiled).
const PREVIEW: bool = option_env!("GITVOLT_PREVIEW_ID").is_some();
const _: () = assert!(!(PACKAGED && PREVIEW), "GITVOLT_PACKAGED and GITVOLT_PREVIEW_ID are two different builds");

/// Whether the test and measurement hooks are read from the environment (`hook`): scripted runs (`GITVOLT_SCRIPT`,
/// `GITVOLT_SHOW`, `GITVOLT_BENCH`), the fake forge (`GITVOLT_TEST_FORGE`), the debug pipe and the rest. A dev or preview
/// build reads them; a packaged one only when compiled with `GITVOLT_TEST_HOOKS=1` (the release workflow's dry-run disk
/// image for its upgrade check; `just test-update`'s package), so a release's binaries never do.
const TEST_HOOKS: bool = hooks_on(PACKAGED, option_env!("GITVOLT_TEST_HOOKS"));

const fn hooks_on(packaged: bool, opt_in: Option<&str>) -> bool {
    !packaged || matches!(opt_in, Some(v) if v.len() == 1 && v.as_bytes()[0] == b'1')
}

/// A test hook's value from the environment; `None` in a build that doesn't read them (`TEST_HOOKS`).
pub(crate) fn hook(key: &str) -> Option<std::ffi::OsString> {
    if TEST_HOOKS { std::env::var_os(key) } else { None }
}

pub(crate) fn hook_var(key: &str) -> Option<String> {
    hook(key).and_then(|v| v.into_string().ok())
}
// The core's test-only API (its `testing` feature) is the harness's alone, but a `cargo build --workspace --release` unifies
// it into this crate too: that build fails here instead of producing an app with it. Debug workspace builds (clippy,
// tests) are unaffected, and `just package` builds this crate alone.
const _: () = assert!(
    cfg!(debug_assertions) || !gitvolt_core::TESTING,
    "gitvolt-core's `testing` feature is on in a release build of gitvolt-gpui: build it alone (`cargo build -p gitvolt-gpui --release`, or `just package`)"
);

/// This build's folder in the user's data, config and cache folders; also its window's app id (Wayland's app_id, X11's
/// WM_CLASS, which the desktop entry's `StartupWMClass` names), its keyring service and, by its config folder, its single
/// instance. GitVolt's own (`gitvolt`, `GitVolt` on macOS) when packaged; `gitvolt-gpui-preview` for the
/// preview, which shares nothing with either; otherwise `gitvolt-gpui`, apart from the installed app's.
const APP_DIR: &str = if PACKAGED {
    gitvolt_core::paths::APP_DIR
} else if PREVIEW {
    "gitvolt-gpui-preview"
} else {
    "gitvolt-gpui"
};

/// GitVolt's own forge tokens (its keyring service, `gitvolt`, and the file beside it when there's no keyring): the
/// packaged app's, being GitVolt; the preview's too, so the accounts copied over with the settings work in both, a token
/// changed in one being the other's. Everything else of the preview stays apart.
const SHARED_TOKENS: bool = PACKAGED || PREVIEW;

/// The keyring service of this build's forge tokens (`SHARED_TOKENS`).
const TOKEN_SERVICE: &str = if SHARED_TOKENS { gitvolt_core::forge::KEYRING_SERVICE } else { APP_DIR };

/// macOS: the forge tokens' one Keychain item (gitvolt-forge's `tokens::one_item`), which the launch reads and an
/// in-app update hands to the new build.
#[cfg(target_os = "macos")]
static KEYCHAIN: std::sync::OnceLock<
    Arc<gitvolt_forge::tokens::one_item::OneItem<gitvolt_forge::tokens::macos::MacKeychain>>,
> = std::sync::OnceLock::new();

/// The system keyring of `TOKEN_SERVICE`: an item per account, or on macOS the one item (`KEYCHAIN`).
fn system_keyring() -> Box<dyn gitvolt_forge::tokens::SecretBackend> {
    #[cfg(target_os = "macos")]
    {
        use gitvolt_forge::tokens::{macos::MacKeychain, one_item::OneItem};
        Box::new(KEYCHAIN.get_or_init(|| Arc::new(OneItem::new(MacKeychain::new(TOKEN_SERVICE)))).clone())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(gitvolt_forge::tokens::KeyringBackend::new(TOKEN_SERVICE))
    }
}

/// macOS: the tokens' item read at launch, off the UI thread, so its one prompt after an update that handed nothing
/// over comes now, not on some account's first use; the per-account items of earlier builds (the accounts of every
/// profile whose token is in the keyring) are copied into it, once. Nothing without the real keychain.
#[cfg(target_os = "macos")]
fn read_keychain_at_launch(store: Arc<gitvolt_core::settings::SettingsStore>) {
    use gitvolt_core::forge::{AccountKey, TokenStorage, hub::ForgeHub};
    let Some(item) = KEYCHAIN.get().cloned() else { return };
    std::thread::spawn(move || {
        let mut legacy = Vec::new();
        for meta in store.state().profiles {
            let Some(p) = store.profile(&meta.id) else { continue };
            let keyring = p.forge_accounts.iter().filter(|a| a.storage == TokenStorage::Keyring);
            legacy.extend(keyring.map(|a| ForgeHub::key_for(&p.id, a).keyring_account()));
            if p.proxy_password == Some(TokenStorage::Keyring) {
                legacy.push(
                    AccountKey { profile: p.id.clone(), host: ":proxy".into(), id: String::new() }.keyring_account(),
                );
            }
        }
        if let Err(e) = item.preload(&legacy) {
            eprintln!("Couldn't read the forge tokens from the Keychain: {}", e.reason());
        }
    });
}

/// The title bar's name: the preview build says it is one.
const APP_NAME: &str = if PREVIEW { "GitVolt (GPUI preview)" } else { "GitVolt" };

/// This build's version: a package build's stamped one (`GITVOLT_BUILD_VERSION`, `2.0.0+202612031200.d1d4d7d` for a local
/// one, the plain version for a release), else Cargo.toml's. The update check compares releases with it.
pub(crate) const APP_VERSION: &str = match option_env!("GITVOLT_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// "Open in…". Stored versions' copies have a cache folder of their own, apart from the app's.
fn with_openers(api: Api, shell_env: Option<Arc<ShellEnv>>) -> Api {
    let child_env: ChildEnvHook = Arc::new(|_| {});
    let api = api.with_openers(Arc::new(detect_system), launcher(child_env.clone(), shell_env));
    let api = match system_default_app(child_env.clone()) {
        Some(default_app) => api.with_default_app(default_app),
        None => api,
    };
    let api = match system_chooser(child_env) {
        Some(chooser) => api.with_chooser(chooser),
        None => api,
    };
    match (gitvolt_core::paths::cache_base(), page_export::open_cache()) {
        // `GITVOLT_NO_AVATARS`: checks on fixtures ask no one for their fictional authors' pictures.
        (Some(cache), Some(open)) if hook("GITVOLT_NO_AVATARS").is_none() => api
            .with_open_cache(open)
            .with_avatars(Arc::new(Gravatar::new(cache.join(APP_DIR).join("avatars"), DEFAULT_BASE_URL))
                as Arc<dyn AvatarProvider>),
        (_, Some(open)) => api.with_open_cache(open),
        _ => api,
    }
}

/// The forge layer, in this build's own folders and keyring service: a profile's id is the same across builds
/// (`default`), so sharing a service would let a build from `target/` overwrite the installed app's tokens. The
/// packaged app (GitVolt itself) and the preview use GitVolt's on purpose (`SHARED_TOKENS`).
///
/// `GITVOLT_TEST_FORGE=<http://127.0.0.1:port>` (or any scripted run, or `off`) never touches the keyring: tokens go in a
/// file in the (isolated) data folder, only the fake forge's hosts can be reached, and a link only prints. Unless
/// `GITVOLT_TEST_KEYCHAIN` is set too: the keyring and the real hosts all the same, for scripts/test-macos-upgrade.sh's
/// in-app update from a fake GitHub, which hands the tokens over.
fn with_forge(api: Api, scripted: bool) -> Api {
    use gitvolt_forge::connector::{Forge, ForgeConfig};
    use gitvolt_forge::endpoints::HostEndpoints;
    use gitvolt_forge::tokens::{FileTokenStore, SystemTokenStore};
    let data = gitvolt_core::paths::data_base().join(APP_DIR);
    let test = match hook("GITVOLT_TEST_KEYCHAIN") {
        Some(_) => None,
        None => hook_var("GITVOLT_TEST_FORGE").or_else(|| scripted.then(|| "off".to_string())),
    };
    if let Some(base) = test {
        let mut overrides = std::collections::HashMap::new();
        // Only ever this machine's own address.
        if base.starts_with("http://127.0.0.1:") {
            overrides.insert(
                "gitlab.example.com".to_string(),
                HostEndpoints { api: format!("{base}/gitlab/api/v4"), web: format!("{base}/gitlab"), avatars: None },
            );
            overrides.insert(
                "github.com".to_string(),
                HostEndpoints {
                    api: format!("{base}/github"),
                    web: format!("{base}/github-web"),
                    avatars: Some(format!("{base}/github-avatars")),
                },
            );
            overrides.insert(
                "forgejo.example.com".to_string(),
                HostEndpoints { api: format!("{base}/forgejo/api/v1"), web: format!("{base}/forgejo"), avatars: None },
            );
        }
        let forge = Forge::new(ForgeConfig { overrides, only_overrides: true, avatar_dir: None });
        let forge = if base.starts_with("http://127.0.0.1:") {
            forge.with_image_bases(
                "github.com",
                vec![format!("{base}/github-web"), format!("{base}/github-images"), format!("{base}/github-avatars")],
            )
        } else {
            forge
        };
        return api
            .with_forge(Arc::new(forge), Arc::new(FileTokenStore::new(data.join("forge-tokens"))))
            .with_url_opener(Arc::new(|url: &str| {
                eprintln!("openUrl {url}");
                Ok(())
            }));
    }
    let child_env: ChildEnvHook = Arc::new(|_| {});
    let avatar_dir = gitvolt_core::paths::cache_base().map(|c| c.join(APP_DIR).join("forge-avatars"));
    let file = if SHARED_TOKENS { gitvolt_core::paths::data_dir() } else { data };
    let tokens = SystemTokenStore::new(Some(system_keyring()), FileTokenStore::new(file.join("forge-tokens")));
    let api = api.with_forge(
        Arc::new(Forge::new(ForgeConfig { overrides: Default::default(), only_overrides: false, avatar_dir })),
        Arc::new(tokens),
    );
    match gitvolt_core::openers::system_url_opener(child_env) {
        Some(opener) => api.with_url_opener(opener),
        None => api,
    }
}

/// The updater's source in a build with no releases (`updates::release_source`): it never asks any host, and Check for updates
/// says so.
struct NoReleases;

fn no_releases() -> GbError {
    GbError::new(GbErrorKind::InvalidInput, "Updates aren't available in this build")
}

impl UpdateSource for NoReleases {
    fn releases(&self) -> ForgeFuture<'_, Vec<GhRelease>> {
        Box::pin(async { Err(no_releases()) })
    }

    fn fetch<'a>(&'a self, _: &'a str) -> ForgeFuture<'a, Vec<u8>> {
        Box::pin(async { Err(no_releases()) })
    }

    fn download<'a>(
        &'a self,
        _: &'a str,
        _: &'a Path,
        _: DownloadProgress,
        _: Arc<AtomicBool>,
    ) -> ForgeFuture<'a, u64> {
        Box::pin(async { Err(no_releases()) })
    }
}

/// The updater: GitVolt's releases for a packaged build, with the install kind its package put beside the binary
/// (`updates::release_source`); none otherwise, for what it can still do: `Request::RelaunchApp`. `restart_app` quits on its
/// answer, from the UI thread, as the update flow does once a Windows installer starts, so the runner's `quit` has nothing to
/// do. A script or a measurement has none (a Restart there says to start it again by hand, and starts nothing), but for a
/// test's fake GitHub on this machine (`updates::scripted_updates`).
fn with_updates(api: Api, scripted: bool) -> Api {
    use gitvolt_core::updates::install::detect_install_kind;
    use gitvolt_forge::updates::GitHubReleases;
    use updates::Releases;
    let releases = updates::release_source(PACKAGED, hook_var("GITVOLT_TEST_FORGE").as_deref());
    if scripted && !updates::scripted_updates(&releases) {
        return api;
    }
    let exe = std::env::current_exe().ok();
    let source: Arc<dyn UpdateSource> = match &releases {
        Releases::None => Arc::new(NoReleases),
        Releases::GitHub => Arc::new(GitHubReleases::github()),
        Releases::Test(base) => Arc::new(GitHubReleases::new(
            &format!("{base}/github"),
            &format!("{base}/github-releases"),
            vec![format!("{base}/github-objects")],
        )),
    };
    let kind = match releases {
        Releases::None => InstallKind::Unpackaged,
        _ => detect_install_kind(
            exe.as_deref().and_then(|e| updates::resources_dir(e, cfg!(target_os = "macos"))).as_deref(),
        ),
    };
    updates::set_has_releases(releases != Releases::None);
    let runner = SystemRunner { hook: Arc::new(|_| {}), quit: Arc::new(|| {}) };
    let dir = gitvolt_core::paths::cache_base().unwrap_or_default().join(APP_DIR).join("updates");
    api.with_updates(UpdateConfig { source, runner: Arc::new(runner), dir, kind, exe, before_swap: before_swap() })
}

/// macOS: once a `.dmg` update has staged the new bundle, the forge tokens go to it (gitvolt-forge's `tokens::macos`),
/// so it reads them with no Keychain prompt. Only GitVolt itself, with the real keychain.
#[cfg(target_os = "macos")]
fn before_swap() -> Option<gitvolt_core::updates::BeforeSwap> {
    let item = KEYCHAIN.get().cloned().filter(|_| PACKAGED)?;
    Some(Arc::new(move |staged: &Path| gitvolt_forge::tokens::macos::hand_off_before_swap(&item, staged)))
}

#[cfg(not(target_os = "macos"))]
fn before_swap() -> Option<gitvolt_core::updates::BeforeSwap> {
    None
}

/// The agent the remote form sends to a machine (docs/decisions/remote-agent.md): the version packaging/agent.json pins,
/// from the agent's own GitHub release (`agent/v<version>`), checked against the SHA-256s this build carries and kept.
/// Made once; another agent version's kept agents (from before an app update) are replaced by this one's in the
/// background (the network is asked only when there are some, and only with remote repositories on: `enabled`, the
/// `remoteRepositories` setting). Only a packaged build carries the pins: a build from source (or a package built before
/// `just pin-agent`, whose digests are placeholders) downloads nothing, and there, and only there,
/// `GITVOLT_AGENT_BINARY` names a local build to send instead.
fn agent_source(
    runtime: &tokio::runtime::Runtime,
    enabled: bool,
) -> (Arc<dyn gitvolt_remote::bootstrap::AgentSource>, backend::Agents) {
    use gitvolt_core::updates::agent::{AgentDownloads, AgentPins, GITHUB_WEB, PINS_JSON};
    let dir = gitvolt_core::paths::data_base().join(APP_DIR).join("remote-agent");
    let releases = Arc::new(gitvolt_forge::updates::GitHubReleases::github());
    let pins = match PACKAGED.then(|| AgentPins::parse(PINS_JSON)) {
        Some(Ok(pins)) => Some(pins),
        Some(Err(e)) => {
            eprintln!("{e}: this build downloads no remote agent");
            None
        }
        None => None,
    };
    let pinned = pins.is_some();
    let downloads = Arc::new(AgentDownloads::new(releases, GITHUB_WEB, pins, dir));
    downloads.set_enabled(enabled);
    match gitvolt_remote::bootstrap::LocalAgent::from_env() {
        Some(_) if pinned => {
            eprintln!(
                "GITVOLT_AGENT_BINARY is ignored: this build sends only the release's agent it carries the SHA-256 of"
            )
        }
        Some(Ok(local)) => {
            let path = std::env::var_os(gitvolt_remote::bootstrap::LOCAL_AGENT_VAR).map(std::path::PathBuf::from);
            return (Arc::new(local), backend::Agents { downloads, local: path });
        }
        Some(Err(e)) => eprintln!("GITVOLT_AGENT_BINARY: {}; the release's agent is used", e.message),
        None => {}
    }
    let refresh = downloads.clone();
    runtime.spawn(async move {
        if let Err(e) = refresh.refresh().await {
            eprintln!("Couldn't refresh the remote agent: {}", e.message);
        }
    });
    (downloads.clone(), backend::Agents { downloads, local: None })
}

type Forwarded = std::sync::mpsc::Receiver<Option<String>>;

fn claim_instance(launch: Option<&str>) -> (Option<Arc<gitvolt_core::instance::Primary>>, Option<Forwarded>) {
    use gitvolt_core::instance::{Claim, claim};
    let Ok(runtime) = gitvolt_core::paths::runtime_dir() else { return (None, None) };
    match claim(&runtime, &gitvolt_core::paths::config_base().join(APP_DIR), launch) {
        Claim::Forwarded => std::process::exit(0),
        Claim::Primary(p) => {
            let (tx, rx) = std::sync::mpsc::channel();
            let p = Arc::new(p);
            if let Err(e) = p.serve(move |path| {
                tx.send(path).ok();
            }) {
                eprintln!("Couldn't listen for later launches: {e}");
            }
            (Some(p), Some(rx))
        }
        Claim::Unguarded(_) => (None, None),
    }
}

fn main() {
    if worker::run_if_worker() || media::run_if_video_worker() {
        return;
    }
    // macOS: the old build, after an in-app update, handing this one the forge tokens; before the single-instance check
    // (the old build is still running) and before anything of the app starts.
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some(gitvolt_forge::tokens::macos::RECEIVE_ARG) {
        std::process::exit(gitvolt_forge::tokens::macos::receive_tokens(TOKEN_SERVICE));
    }
    // Git and ssh run this binary as their askpass: it asks the running app over its socket, prints
    // the answer and exits, before any of the app starts.
    if let Some(code) = gitvolt_core::askpass::run_client_from_env() {
        std::process::exit(code);
    }
    bench::mark("main");
    let path = std::env::args().nth(1).or_else(|| std::env::var("GITVOLT_OPEN").ok()).filter(|p| !p.is_empty());
    // The single instance, by this build's own config folder: a later launch hands its path over and goes. A script or a
    // measurement is a process of its own.
    let scripted = ["GITVOLT_BENCH", "GITVOLT_SHOW", "GITVOLT_SCRIPT"].iter().any(|k| hook(k).is_some());
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a tokio runtime");
    let handle = runtime.handle().clone();
    // Serving later launches registers its socket with the runtime, so it has to be running by then.
    let (instance, mut forwarded) = if scripted {
        (None, None)
    } else {
        let _entered = runtime.enter();
        claim_instance(path.as_deref())
    };
    // The login shell's environment, captured once: git started meanwhile waits for it, bounded. Started now, before
    // anything else, so a slow shell setup runs while the rest starts; a launch that hands its path over never gets here.
    let shell_env = ShellEnv::from_login_shell();
    shell_env.start(std::env::vars_os().collect());
    // The UI font asks GTK's settings (a D-Bus call) or fontconfig: meanwhile too, off the thread the window opens on.
    let font = std::thread::spawn(ui_font);
    let cli = GitCli::new(Arc::new(CommandLog::new(1000))).with_shell_env(shell_env.clone());
    let opener_env = cli.shell_env().cloned();
    let api =
        Api::new(cli, None).with_app_version(APP_VERSION).with_data_dir(gitvolt_core::paths::data_base().join(APP_DIR));
    // The profile and the settings (recent repositories, presets, file colours): GitVolt's own when packaged, else in a folder of
    // this build's own, never the CEF app's.
    let store = gitvolt_core::settings::SettingsStore::open(gitvolt_core::paths::config_base().join(APP_DIR));
    let exit_store = store.clone();
    let saved_store = store.clone();
    let saved = store.state();
    #[cfg(target_os = "macos")]
    let keychain_store = store.clone();
    let api = with_updates(with_forge(api.with_store(store), scripted), scripted);
    // This build's log files, in its cache folder (GitVolt's own when packaged): Settings' Debug logging and Logs folder work on them.
    let logging = gitvolt_core::paths::cache_base()
        .and_then(|c| gitvolt_core::logging::init(&c.join(APP_DIR).join("logs"), false, false).ok());
    let (api, _log_guard) = match logging {
        Some(l) => (api.with_log_handle(l.handle), Some(l.guard)),
        None => (api, None),
    };
    let api = Arc::new(with_openers(api, opener_env));
    // Once the log is up, which it writes to.
    #[cfg(target_os = "macos")]
    read_keychain_at_launch(keychain_store);
    runtime.spawn(shell_env.warm());
    // Week-old copies of stored versions written for "Open in…", as 1.x dropped them at startup. A later launch that hands
    // its path over never gets here, and the copies' folder is this build's own.
    if let Some(open) = page_export::open_cache() {
        runtime.spawn_blocking(move || gitvolt_core::open_copy::clean(&open, gitvolt_core::open_copy::MAX_AGE));
    }
    // The automatic update check (Settings › Updates); a build without releases has nothing to ask.
    if updates::has_releases() {
        runtime.spawn(api.update_checks());
    }
    // The per-session askpass socket, before anything can run a network command. Without it the app
    // still runs: a credential prompt then just fails (`GIT_TERMINAL_PROMPT=0`).
    let askpass = std::env::current_exe().and_then(|exe| Ok((gitvolt_core::paths::runtime_dir()?, exe)));
    match askpass {
        Ok((dir, exe)) => {
            if let Err(e) = runtime.block_on(api.start_askpass(&dir, exe)) {
                eprintln!("The askpass socket is unavailable in {}: {e}; credential prompts will fail", dir.display());
            }
        }
        Err(e) => eprintln!("Askpass is unavailable: {e}; credential prompts will fail"),
    }
    let (agent_source, agents) = agent_source(&runtime, saved.settings.remote_repositories);
    let mut agents = Some(agents);
    let exit_api = api.clone();
    bench::mark("before_platform");
    // 1.x's drafts and view preferences, from its Chromium profile, before the zoom, layout and drafts are read; once.
    if !scripted {
        local_storage::import_once();
    }
    zoom::set_percent(zoom::parse_zoom(layout::saved_zoom()).unwrap_or(100));
    Application::with_platform(Rc::new(zoom::Zoomed(gpui_platform::current_platform(false)))).with_assets(Assets).run(
        move |cx: &mut App| {
            bench::mark("platform_up");
            app::bind_keys(cx);
            ui::init(cx);
            let font = font.join().unwrap_or_else(|_| ".SystemUIFont".into());
            ui::set_font(font.clone(), cx);
            // `prefers-reduced-motion`: read once, off the UI thread.
            let reduce = cx.background_executor().spawn(async { ui::ease::os_reduce_motion() });
            cx.spawn(async move |cx| {
                let reduce = reduce.await;
                cx.update(|cx| cx.set_reduce_motion(reduce));
            })
            .detach();
            // The saved theme before the first paint: a light theme's user never sees the dark one. Following the
            // system, the one for its mode now.
            theme::set_system_dark(theme::is_dark(cx.window_appearance()));
            if let Ok(v) = serde_json::to_value(&saved.settings) {
                theme::apply(theme::theme_def(theme::shown_theme_id(&v, theme::system_dark()), &v["customThemes"]));
            }
            // The bundled editor and UI fonts (`glyphs::bundled_fonts`); what they lack falls back to the system's.
            if let Err(e) = cx.text_system().add_fonts(glyphs::bundled_fonts()) {
                eprintln!("Couldn't load the bundled fonts: {e}");
            }
            // The window as it was left; the first time, the web UI's first size.
            let start = saved_store.state().settings;
            let chrome = chrome::WindowChrome::at_start(
                start.system_title_bar,
                start.compact_title_bar,
                std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
                std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            );
            let saved_window = saved_store.window();
            let start_size = saved_window
                .as_ref()
                .map_or(size(px(1600.), px(900.)), |w| size(px(w.width as f32), px(w.height as f32)));
            // Never all of a monitor (the web's `fit_size`).
            let start_size = cx
                .primary_display()
                .map_or(start_size, |d| chrome::fit_size(start_size, d.bounds().size, d.visible_bounds().size));
            // The saved size and the first one are the screen's pixels, as the web's (its zoom is the page's, not the
            // window's): the zoomed app opens it at that over the zoom, which the platform scales back up.
            // Centred as the screen has it, then its size in the app's pixels.
            // Where it was, where the window can place itself and it's mostly on the screens there now (`chrome::saved_origin`).
            let can_place = cx.compositor_name() != "Wayland";
            let work_areas: Vec<Bounds<Pixels>> = cx.displays().iter().map(|d| d.visible_bounds()).collect();
            let saved_at =
                saved_window.as_ref().and_then(|w| chrome::saved_origin(w.x, w.y, start_size, &work_areas, can_place));
            chrome::hold_place(saved_at.is_some());
            let origin = saved_at.unwrap_or_else(|| Bounds::centered(None, start_size, cx).origin);
            let bounds = Bounds::new(origin, zoom::in_app_pixels(start_size));
            let options = WindowOptions {
                window_bounds: Some(if saved_window.as_ref().is_some_and(|w| w.maximized) {
                    WindowBounds::Maximized(bounds)
                } else {
                    WindowBounds::Windowed(bounds)
                }),
                titlebar: chrome::titlebar(chrome),
                // macOS: GitVolt's own title bar moves the window (`start_window_move`), and its clicks aren't held back for a double click.
                app_owns_titlebar_drag: chrome.custom,
                // 1.x's minimum, the screen's pixels as the web's.
                window_min_size: Some(zoom::in_app_pixels(size(px(900.), px(500.)))),
                window_decorations: Some(if chrome.custom {
                    WindowDecorations::Client
                } else {
                    WindowDecorations::Server
                }),
                app_id: Some(APP_DIR.into()),
                // Measuring: a window behind another isn't throttled to GPUI's 24 Hz.
                inactive_frame_interval: hook("GITVOLT_BENCH").map(|_| std::time::Duration::ZERO),
                ..Default::default()
            };
            let mut forwarded = forwarded.take();
            let agent_source = agent_source.clone();
            let result = cx.open_window(options, move |window, cx| {
                bench::mark("window_open");
                let view = cx.new(|cx| {
                    let v = GitVolt::new(api.clone(), handle.clone(), font.clone(), cx);
                    v.api.set_agent_source(agent_source.clone());
                    if let Some(agents) = agents.take() {
                        v.api.set_agents(agents);
                    }
                    v
                });
                if cfg!(target_os = "macos") {
                    mac_menu_bar::set(window.window_handle(), view.downgrade(), cx);
                }
                view.update(cx, |v, cx| {
                    window.focus(&v.focus, cx);
                    v.load_layout();
                    v.load_drafts();
                    v.listen(cx);
                    v.show_last_crash(cx);
                    crate::chrome::read_title_clicks();
                    cx.observe_window_activation(window, |this, window, cx| {
                        if window.is_window_active() {
                            crate::chrome::read_title_clicks();
                        }
                        if !window.is_window_active() {
                            this.blur_branch_drag(cx);
                            this.blur_head_drag(cx);
                        }
                        this.forge_on_focus(window.is_window_active(), cx);
                        this.recheck_on_focus(window.is_window_active(), cx);
                        if window.is_window_active() {
                            this.settings_on_focus(cx);
                            this.lfs_on_focus(cx);
                            this.read_group_changes(cx);
                            this.videos_on_focus(cx);
                            this.fetch_on_focus(cx);
                        }
                    })
                    .detach();
                    // The system switching between light and dark mode: an event, nothing polled.
                    cx.observe_window_appearance(window, |this, window, cx| {
                        if theme::set_system_dark(theme::is_dark(window.appearance())) {
                            this.sync_theme(cx);
                            cx.notify();
                        }
                    })
                    .detach();
                    cx.observe_window_visibility(window, |this, _, window, cx| {
                        this.window_hidden = !window.is_visible();
                        if !this.window_hidden {
                            this.fetch_on_focus(cx);
                        }
                    })
                    .detach();
                    let geometry = saved_store.clone();
                    cx.observe_window_bounds(window, move |_, window, _| {
                        // Its place too where it has one: a maximized window keeps the last normal one's.
                        // Full screen keeps the last normal size: the monitor's own, restored as a normal window's, would cover all of it.
                        if window.is_fullscreen() {
                            return;
                        }
                        let maximized = window.is_maximized();
                        let b = window.window_bounds().get_bounds();
                        let was = geometry.window();
                        let size_now = if maximized {
                            was.as_ref().map_or((b.size.width.as_f32() as f64, b.size.height.as_f32() as f64), |w| {
                                (w.width, w.height)
                            })
                        } else {
                            (b.size.width.as_f32() as f64, b.size.height.as_f32() as f64)
                        };
                        let (x, y) = match (can_place, maximized) {
                            (false, _) => (None, None),
                            (true, true) => (was.as_ref().and_then(|w| w.x), was.as_ref().and_then(|w| w.y)),
                            (true, false) => (Some(b.origin.x.as_f32() as f64), Some(b.origin.y.as_f32() as f64)),
                        };
                        geometry.save_window(gitvolt_core::settings::WindowGeometry {
                            x,
                            y,
                            width: size_now.0,
                            height: size_now.1,
                            maximized,
                            monitor: None,
                        });
                    })
                    .detach();
                    // A later launch's path: a tab, and the window comes forward.
                    if let Some(rx) = forwarded.take() {
                        v.listen_for_launches(rx, cx);
                    }
                    v.start_path = path.clone();
                    v.chrome = chrome;
                });
                let closing = view.clone();
                window.on_window_should_close(cx, move |_, cx| closing.update(cx, |v, cx| v.may_close(cx)));
                if scripted {
                    bench::start(view.clone(), window, cx);
                }
                bench::start_debug_pipe(view.clone(), window, cx);
                let layer = ui::spin::SpinLayer::new(window, cx);
                cx.new(|_| Root { app: view, layer })
            });
            cx.spawn(async move |cx| {
                if let Err(e) = result.await {
                    eprintln!("Couldn't open a window: {e}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        },
    );
    if let Err(e) = exit_store.flush_now() {
        eprintln!("Couldn't save the settings: {}", e.message);
    }
    // The socket file would otherwise stay behind in the runtime folder.
    if let Some(askpass) = exit_api.askpass() {
        askpass.close();
    }
    if let Some(i) = instance {
        i.close();
    }
    drop(runtime);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_packaged_build_reads_no_test_hooks_unless_compiled_to() {
        assert!(hooks_on(false, None), "dev and preview builds");
        assert!(!hooks_on(true, None));
        assert!(!hooks_on(true, Some("")), "a CI variable set empty");
        assert!(!hooks_on(true, Some("0")));
        assert!(hooks_on(true, Some("1")));
    }
}

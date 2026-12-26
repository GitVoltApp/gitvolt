//! The app's own requests: settings and profiles, logs and diagnostics, credential prompts,
//! updates, the folder picker, scans, fonts and forwarded launches.

use super::{Api, MAX_OPEN_REQUESTS, blocking};
use crate::askpass::AskpassServer;
use crate::error::{GbError, GbErrorKind};
use crate::events::AppEvent;
use crate::identity::GitIdentityInfo;
use crate::ops::OpId;
use crate::scan::ScannedRepo;
use crate::settings::{AppSettings, Profile, ProfileMeta, StatePayload};
use crate::updates::UpdateState;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Api {
    /// The update state back to unchecked (the harness's reset).
    pub fn reset_updates(&self) {
        if let Some(u) = &self.updates {
            u.reset();
        }
    }

    pub(super) fn updates(&self) -> Result<&Arc<crate::updates::Updates>, GbError> {
        self.updates
            .as_ref()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Updates aren't available in this build"))
    }

    /// The automatic update check (Settings › Updates): `FIRST_CHECK_DELAY` after startup, then
    /// once a day, while the setting is on. The app spawns it; the harness and tests don't.
    pub fn update_checks(self: &Arc<Self>) -> impl std::future::Future<Output = ()> + Send + 'static {
        let updates = self.updates.clone();
        let api = Arc::downgrade(self);
        async move {
            let Some(updates) = updates else { return };
            tokio::time::sleep(crate::updates::FIRST_CHECK_DELAY).await;
            loop {
                let Some(api) = api.upgrade() else { return };
                let settings = api.store.state().settings;
                let now = api.now();
                drop(api);
                if settings.update_check
                    && updates.due(now)
                    && let Err(e) = updates.check(settings.update_prereleases, now).await
                {
                    tracing::info!(target: "gitvolt_core::updates", "the update check failed: {}", e.message);
                }
                tokio::time::sleep(crate::updates::CHECK_TICK).await;
            }
        }
    }

    /// A later launch's path (the single-instance guard): queued for `takeOpenRequests`,
    /// then announced as `openRequested`. The UI takes the queue on that event and once at boot,
    /// so a path forwarded before the page listened (startup, a reload) still opens, and once.
    pub fn request_open(&self, path: String) {
        {
            let mut queue = self.open_requests.lock().expect("open requests poisoned");
            if queue.len() >= MAX_OPEN_REQUESTS {
                queue.remove(0);
            }
            queue.push(path.clone());
        }
        self.bus.emit(AppEvent::OpenRequested { path });
    }

    /// Takes (and clears) the queued `request_open` paths, oldest first.
    pub fn take_open_requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.open_requests.lock().expect("open requests poisoned"))
    }

    /// Drops every cached `scanRepos` result (the harness's reset).
    pub fn forget_scans(&self) {
        self.scans.lock().expect("scans poisoned").clear();
    }

    /// One folder's scan: absolute roots only, cached per root unless `refresh`.
    pub(super) async fn scan_root(&self, root: String, refresh: bool) -> Result<Vec<ScannedRepo>, GbError> {
        if !Path::new(&root).is_absolute() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("not an absolute folder: {root}")));
        }
        if !refresh && let Some(hit) = self.scans.lock().expect("scans poisoned").get(&root).cloned() {
            return Ok(hit);
        }
        let dir = PathBuf::from(&root);
        let found = blocking(move || Ok(crate::scan::scan_repos(&dir))).await?;
        self.scans.lock().expect("scans poisoned").insert(root, found.clone());
        Ok(found)
    }

    /// Pushes the Gravatar on/off setting to the avatar provider.
    pub(super) fn apply_avatar_setting(&self, on: bool) {
        if let Some(p) = &self.avatars {
            p.set_enabled(on);
        }
    }

    /// Starts the askpass socket in `dir`. `exe` is the binary git runs as askpass.
    /// A second call keeps the first server.
    pub async fn start_askpass(&self, dir: &Path, exe: PathBuf) -> std::io::Result<()> {
        if self.askpass.get().is_some() {
            return Ok(());
        }
        let server = AskpassServer::start(dir, exe, self.ops.clone(), self.bus.clone()).await?;
        // An HTTPS prompt's "Use SSH instead" asks the forge for the project's SSH URL first.
        if let Some(hub) = self.forge.clone() {
            let store = self.store.clone();
            server.set_forge_ssh_url(Arc::new(move |url: String| {
                let (hub, store) = (hub.clone(), store.clone());
                Box::pin(async move { hub.ssh_clone_url(&store, &url).await })
            }));
        }
        if let Err(extra) = self.askpass.set(server) {
            extra.close();
        }
        Ok(())
    }

    /// The forge's SSH clone URL for an HTTPS remote URL, from the profile's accounts (an HTTPS prompt's "Use SSH
    /// instead"): a remote agent asks the app for it (`gitvolt_remote::Call::ForgeSshUrl`). `None`: none known.
    pub async fn forge_ssh_url(&self, url: &str) -> Option<String> {
        self.forge.as_ref()?.ssh_clone_url(&self.store, url).await
    }

    /// For `ssh` connecting to a remote agent's machine: askpass's environment under an op of its own, registered
    /// while the returned guard lives, so a key's passphrase or a password comes to the app's credential prompt as a
    /// `git fetch`'s does. No event says the op started: it's the prompt's, not an op the UI lists. Not `interactive`
    /// (a reconnect no one asked for): a prompt is refused, and the guard's `auth_denied` says one was needed. A host
    /// key's question (a jump host's) is always refused. `None` without askpass.
    pub fn connect_prompts(
        &self,
        interactive: bool,
    ) -> Option<(crate::ops::OpGuard, Vec<(std::ffi::OsString, std::ffi::OsString)>)> {
        let server = self.askpass.get()?;
        let op = self.ops.begin(crate::events::OpKind::Clone, None, interactive);
        op.refuse_host_keys();
        let env = server.env_for(Some(op.id));
        Some((op, env))
    }

    /// Environment for a network command belonging to `op`: askpass's (none if askpass isn't
    /// running: git then fails a prompt at once, `GIT_TERMINAL_PROMPT=0`), and for a GitVolt-started
    /// (non-interactive) op, `GCM_INTERACTIVE=never` too, so Git Credential Manager never shows
    /// its own prompt for a background fetch either.
    pub(crate) fn net_env(&self, op: OpId) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        let mut env = self.askpass.get().map(|s| s.env_for(Some(op))).unwrap_or_default();
        if self.ops.get(op).is_some_and(|e| !e.interactive) {
            env.push(("GCM_INTERACTIVE".into(), "never".into()));
        }
        env
    }

    /// Applies the active profile's extra gitconfig to every git command: after
    /// loading the store, and whenever the profile (or which one is active) changes.
    pub(super) fn apply_profile_git_config(&self) {
        let inc =
            self.store.with_profile(|p| p.extra_gitconfig.clone()).filter(|p| !p.trim().is_empty()).map(PathBuf::from);
        self.cli.set_include_path(inc);
    }

    /// The font families, listed on the blocking pool on first use (or `refresh`), then cached.
    pub(super) async fn font_families(&self, refresh: bool) -> Result<Arc<Vec<crate::fonts::FontFamily>>, GbError> {
        let mut cached = self.font_families.lock().await;
        if let Some(list) = cached.as_ref().filter(|_| !refresh) {
            return Ok(list.clone());
        }
        let source = self.font_source.clone();
        let list = Arc::new(
            tokio::task::spawn_blocking(move || source())
                .await
                .map_err(|e| GbError::other(format!("couldn't list the fonts: {e}")))?,
        );
        *cached = Some(list.clone());
        Ok(list)
    }

    pub(super) fn set_debug_logging(&self, debug: bool) -> Result<(), GbError> {
        if let Some(h) = &self.log {
            h.set_debug(debug)?;
        }
        Ok(())
    }

    pub(super) async fn diagnostics(&self, ui: crate::diagnostics::UiDiagnostics) -> Result<String, GbError> {
        let git_version = self.cli.check_version().await.ok();
        Ok(crate::diagnostics::format(&crate::diagnostics::DiagnosticsInput {
            app_version: &self.app_version,
            runtime: &self.runtime_info,
            git_version,
            os: crate::diagnostics::os_description(),
            session: crate::diagnostics::session_description(),
            ui: &ui,
        }))
    }

    pub(super) async fn load_state(&self) -> Result<StatePayload, GbError> {
        self.apply_profile_git_config();
        self.apply_network().await;
        let mut state = self.store.state();
        state.profile.migrate_repos_folders(self.home.as_deref());
        self.apply_avatar_setting(state.settings.gravatar);
        Ok(state)
    }

    // --- network ---
    /// The active profile's network settings, for every HTTP client from its next request on
    /// (`network::set_active`). The manual proxy's password is read from the token store only
    /// when the settings changed: a profile save (a sidebar drag) mustn't read the keyring.
    pub(super) async fn apply_network(&self) {
        let (id, settings, storage) =
            self.store.with_profile(|p| (p.id.clone(), crate::network::NetworkSettings::of(p), p.proxy_password));
        let wanted = (id.clone(), settings.clone(), storage);
        let _held = self.network_applied.lock().await;
        if self.network_seen.lock().expect("network poisoned").as_ref() == Some(&wanted) {
            return;
        }
        let manual = matches!(settings.proxy, crate::network::ProxySetting::Manual { .. });
        let proxy_password = match (storage, &self.forge) {
            (Some(storage), Some(hub)) if manual => match hub.proxy_password(&id, storage).await {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!("the proxy's password couldn't be read: {}", e.message);
                    None
                }
            },
            _ => None,
        };
        crate::network::set_active(crate::network::ActiveNetwork { settings, proxy_password });
        *self.network_seen.lock().expect("network poisoned") = Some(wanted);
    }

    /// Settings › Network's problems, the environment's proxy, and git's own config where git
    /// would read it (the worktree's, else the global and the profile's extra config).
    pub(super) async fn network_status(
        &self,
        repo: Option<u32>,
        worktree: Option<String>,
    ) -> Result<crate::network::NetworkStatus, GbError> {
        let root = match (repo, worktree) {
            (Some(repo), Some(worktree)) => {
                let h = self.handle(repo)?;
                Some(self.worktree_dir(&h, &worktree).await?)
            }
            _ => None,
        };
        let profile = self.store.active_profile();
        let mut status = blocking(move || Ok(crate::network::check(&profile, |v| std::env::var(v).ok()))).await?;
        status.git = crate::network::git_network(&self.cli, root.as_deref()).await?;
        Ok(status)
    }

    /// The manual proxy's password, into the token store (`None` deletes it): where it went.
    pub(super) async fn set_proxy_password(
        &self,
        password: Option<crate::redact::Secret>,
    ) -> Result<Option<crate::forge::TokenStorage>, GbError> {
        let hub = self
            .forge
            .as_ref()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Proxy passwords aren't available in this build"))?;
        let password = password.filter(|p| !p.is_empty());
        if let Some(problem) = password.as_ref().and_then(|p| crate::network::proxy_password_problem(p.expose())) {
            return Err(GbError::new(GbErrorKind::InvalidInput, problem));
        }
        let id = self.store.with_profile(|p| p.id.clone());
        let storage = hub.set_proxy_password(&id, password).await?;
        self.store.set_proxy_password(&id, storage)?;
        // A new password where the old one was kept looks unchanged to `apply_network`: read it again.
        *self.network_seen.lock().expect("network poisoned") = None;
        self.apply_network().await;
        Ok(storage)
    }
    // --- end network ---

    pub(super) fn save_settings(&self, settings: AppSettings) -> Result<(), GbError> {
        self.apply_avatar_setting(settings.gravatar);
        self.store.save_settings(settings);
        Ok(())
    }

    pub(super) async fn save_profile(&self, profile: Box<Profile>) -> Result<(), GbError> {
        self.store.save_profile(*profile)?;
        self.apply_profile_git_config();
        self.apply_network().await;
        Ok(())
    }

    pub(super) async fn switch_profile(&self, id: String) -> Result<StatePayload, GbError> {
        let mut st = self.store.switch_profile(&id)?;
        st.profile.migrate_repos_folders(self.home.as_deref());
        self.apply_profile_git_config();
        self.apply_network().await;
        Ok(st)
    }

    pub(super) async fn delete_profile(&self, id: String) -> Result<Vec<ProfileMeta>, GbError> {
        // --- its tokens go with it ---
        let gone = self.store.profile(&id);
        let left = self.store.delete_profile(&id)?;
        if let (Some(hub), Some(p)) = (&self.forge, gone) {
            hub.forget_profile(&p).await;
        }
        Ok(left)
    }

    pub(super) fn auth_answer(&self, prompt: u64, answer: Option<String>) -> Result<(), GbError> {
        let server =
            self.askpass.get().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "askpass is not running"))?;
        server.answer(prompt, answer)?;
        Ok(())
    }

    pub(super) fn auth_use_ssh(&self, prompt: u64) -> Result<(), GbError> {
        let server =
            self.askpass.get().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "askpass is not running"))?;
        server.use_ssh(prompt)?;
        Ok(())
    }

    pub(super) async fn update_check(&self) -> Result<UpdateState, GbError> {
        let include_pre = self.store.with_settings(|s| s.update_prereleases);
        self.updates()?.check(include_pre, self.now()).await
    }

    pub(super) fn relaunch_app(&self) -> Result<(), GbError> {
        let updates = self.updates.as_ref().ok_or_else(|| {
            GbError::new(GbErrorKind::InvalidInput, "GitVolt can't restart itself here: start it again yourself")
        })?;
        updates.relaunch()
    }

    pub(super) async fn pick_folder(&self, start: Option<String>) -> Result<Option<String>, GbError> {
        let Some(picker) = self.folder_picker.clone() else { return Ok(Option::<String>::None) };
        let start = start.map(PathBuf::from).filter(|p| p.is_absolute());
        let picked = blocking(move || Ok(picker(start.as_deref()))).await?;
        Ok(picked.map(|p| p.display().to_string()))
    }

    pub(super) async fn save_export(
        &self,
        suggested_name: String,
        contents: String,
    ) -> Result<Option<String>, GbError> {
        crate::export::check(&suggested_name, &contents)?;
        let Some(picker) = self.folder_picker.clone() else { return Ok(Option::<String>::None) };
        let state = self.store.state();
        let start = state
            .profile
            .repos_folders
            .as_ref()
            .and_then(|f| f.first())
            .or(state.profile.repos_folder.as_ref())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let written = blocking(move || match picker(start.as_deref()) {
            Some(dir) => crate::export::write(&dir, &suggested_name, &contents).map(Some),
            None => Ok(None),
        })
        .await?;
        Ok(written.map(|p| p.display().to_string()))
    }

    pub(super) async fn git_identity(
        &self,
        repo: Option<u32>,
        worktree: Option<String>,
    ) -> Result<GitIdentityInfo, GbError> {
        let root = match (repo, worktree) {
            (Some(repo), Some(worktree)) => {
                let h = self.handle(repo)?;
                Some(self.worktree_dir(&h, &worktree).await?)
            }
            _ => None,
        };
        crate::identity::git_identity(&self.cli, root.as_deref()).await
    }

    pub(super) async fn scan_folders(&self, roots: Vec<String>, refresh: bool) -> Result<Vec<ScannedRepo>, GbError> {
        let mut seen = std::collections::HashSet::new();
        let roots: Vec<String> = roots.into_iter().filter(|r| seen.insert(r.clone())).collect();
        let scans = futures_util::future::join_all(roots.into_iter().map(|r| self.scan_root(r, refresh))).await;
        Ok(crate::scan::merge_scans(scans.into_iter().filter_map(Result::ok)))
    }

    /// A few at a time: a status reads the whole worktree.
    pub(super) async fn wip_counts(&self, paths: Vec<String>) -> BTreeMap<String, crate::status::WipCounts> {
        use futures_util::StreamExt;
        let count = |path: String| async move {
            let root = Path::new(&path);
            if !root.is_absolute() || !root.is_dir() {
                return None;
            }
            let entries = crate::status::status(&self.cli, root).await.ok()?;
            Some((path, crate::status::summarize(&entries)))
        };
        let counts = futures_util::stream::iter(paths).map(count).buffer_unordered(4);
        counts.filter_map(std::future::ready).collect().await
    }
}

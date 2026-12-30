//! The remote form's handlers: connecting (the repository opens in the Open tab's place), the folder browser, the
//! `noexec` question, the suggestions, and a connection's end (Close connection, an idle one let go).

use super::{
    Browser, FolderPick, MAX_SUGGESTIONS, agent_folder, boot_error_text, container_names, forget_connection, in_home,
    label_of, listing_of, remember_connection, saved_for, ssh_config_hosts, step_text, transport_name,
};
use crate::app::GitVolt;
use crate::backend::{BootFailure, ConnectSpec};
use gitvolt_core::api::Request;
use gitvolt_core::error::GbError;
use gitvolt_core::settings::RemoteTransport;
use gitvolt_remote::bootstrap::{BootError, BootStep, Progress};
use gpui::*;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long `docker ps` (`podman ps`) may take before the container field goes without suggestions.
const PS_WAIT: Duration = Duration::from_secs(5);

/// What a start was for.
enum Started {
    Opened(crate::tabs::Opened),
    Listed(Value),
}

/// Where a start was asked for: whether in a tab waiting to be connected, and the profile.
#[derive(Clone, PartialEq)]
struct Origin {
    waiting: bool,
    profile: Value,
}

impl GitVolt {
    fn start_origin(&self, id: u32) -> Origin {
        let waiting = self.tabs.iter().any(|t| t.id == id && t.reconnect.is_some());
        Origin { waiting, profile: self.profile["id"].clone() }
    }

    /// Connect: the repository at the path opens in this Open tab's place.
    pub(crate) fn connect_remote(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(f) = self.remote_form_mut(id) {
            f.follows = false;
        }
        self.start_remote(id, false, cx);
    }

    /// Browse…: connects, then lists the path's folders (the home folder's, with no path).
    pub(crate) fn browse_remote(&mut self, id: u32, cx: &mut Context<Self>) {
        let browsing = self.remote_form_mut(id).and_then(|f| f.browser.as_ref().map(|b| b.key.clone()));
        let windows = self.api.windows_remotes();
        let Some(f) = self.remote_form_mut(id) else { return };
        let fields = f.fields(windows, cx);
        if fields.problem().is_some() {
            return;
        }
        // Already connected there: list at once.
        if let (Some(key), Ok(t)) = (browsing, fields.transport())
            && key == t.key()
            && self.api.connection(&key).is_some()
        {
            let path = if fields.path.is_empty() { "~".to_string() } else { fields.path };
            return self.remote_list(id, path, cx);
        }
        self.start_remote(id, true, cx);
    }

    pub(super) fn start_remote(&mut self, id: u32, browse: bool, cx: &mut Context<Self>) {
        // Off, the box explains the feature instead: connecting needs it on (a saved connection's row too).
        if !self.remote_enabled() {
            return;
        }
        let windows = self.api.windows_remotes();
        let Some(f) = self.remote_form_mut(id) else { return };
        let fields = f.fields(windows, cx);
        if f.busy.is_some() || !fields.has_target() || (!browse && !fields.ready()) {
            return;
        }
        let transport = match fields.transport() {
            Ok(t) => t,
            Err(e) => {
                f.error = Some(e);
                return cx.notify();
            }
        };
        let (key, label) = (transport.key(), label_of(&transport));
        f.busy = Some(step_text(&BootStep::Connecting));
        f.error = None;
        f.no_exec = None;
        f.want_browse = browse;
        f.key = Some(key.clone());
        f.attempt += 1;
        let attempt = f.attempt;
        // A waiting tab is what was last asked of it, connected or not.
        let tab = self.tabs.iter_mut().find(|t| t.id == id);
        if let Some((tab, was)) = tab.filter(|_| !browse).and_then(|t| t.reconnect.clone().map(|was| (t, was))) {
            let asked = fields.saved(&fields.path, was["openedAt"].as_i64().unwrap_or(0));
            if asked != was {
                tab.reconnect = Some(asked);
                tab.relabel();
                self.save_tabs(cx);
            }
        }
        let origin = self.start_origin(id);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<BootStep>();
        // Let go once connected, so the steps' reader ends; a reconnect's steps go nowhere.
        let sender = Arc::new(Mutex::new(Some(tx)));
        let progress: Progress = {
            let sender = sender.clone();
            Arc::new(move |step| {
                if let Some(tx) = &*sender.lock().unwrap_or_else(|e| e.into_inner()) {
                    let _ = tx.send(step);
                }
            })
        };
        let failed: BootFailure = Arc::default();
        let connector =
            self.api.connector(ConnectSpec { transport, options: fields.options() }, progress, failed.clone());
        let (api, path, asked) = (self.api.clone(), fields.path.clone(), fields.clone());
        let (conn_key, conn_label) = (key.clone(), label.clone());
        let job = self.rt.spawn(async move {
            let conn = api.connect(&conn_key, &conn_label, connector).await;
            sender.lock().unwrap_or_else(|e| e.into_inner()).take();
            let conn = conn?;
            if browse {
                let at = if path.is_empty() { "~".to_string() } else { path };
                return Ok(Started::Listed(api.list_folders(&conn, at).await?));
            }
            // `~` is the remote user's home, which its agent knows: the repository opens, and is remembered, by its
            // absolute path.
            let path = if path.starts_with('~') {
                let home = api.list_folders(&conn, "~".into()).await?;
                in_home(&path, home["path"].as_str().unwrap_or_default())
            } else {
                path
            };
            let v = api.open_remote(&conn, path).await?;
            let repo = v["id"].as_u64().unwrap_or(0) as u32;
            api.show_worktree(repo, v["worktree"].as_str().unwrap_or_default());
            let watch = api.clone();
            tokio::spawn(async move {
                if let Err(e) = watch.dispatch(Request::WatchRepo { repo }).await {
                    eprintln!("Couldn't watch remote repository {repo}: {}", e.message);
                }
            });
            Ok::<_, GbError>(Started::Opened(crate::tabs::Opened {
                id: repo,
                name: v["name"].as_str().unwrap_or_default().to_string(),
                worktree: v["worktree"].as_str().unwrap_or_default().to_string(),
                path: v["path"].as_str().unwrap_or_default().to_string(),
            }))
        });
        if let Some(f) = self.remote_form_mut(id) {
            f.task = Some(job.abort_handle());
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            while let Some(step) = rx.recv().await {
                if this.update(cx, |this, cx| this.remote_progress(id, attempt, &step, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        // A test waits for the connection here, as `open_remote_tab` does.
        #[cfg(test)]
        let job = std::future::ready(self.rt.block_on(job));
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.remote_started((id, attempt, origin), (key, label, asked), result, failed, cx)
            })
            .ok();
        })
        .detach();
    }

    /// A step of the start `attempt`, while it's the one running.
    pub(crate) fn remote_progress(&mut self, id: u32, attempt: u64, step: &BootStep, cx: &mut Context<Self>) {
        if let Some(f) = self.remote_form_mut(id).filter(|f| f.attempt == attempt && f.busy.is_some()) {
            f.busy = Some(step_text(step));
            cx.notify();
        }
    }

    fn remote_started(
        &mut self,
        (id, attempt, origin): (u32, u64, Origin),
        (key, label, fields): (String, String, super::Fields),
        result: Result<Result<Started, GbError>, tokio::task::JoinError>,
        failed: BootFailure,
        cx: &mut Context<Self>,
    ) {
        if let Ok(Ok(Started::Opened(_))) = &result {
            self.reached.insert(key.clone(), fields.saved("", chrono::Utc::now().timestamp()));
        }
        if self.remote_form_mut(id).is_none_or(|f| f.attempt != attempt) {
            // The Open tab went (or was cancelled): what opened gets its own tab. Not one waiting to be connected, which
            // was closed, nor another profile's.
            if let (true, Ok(Ok(Started::Opened(o)))) = (self.remote_form_mut(id).is_none(), result) {
                if !origin.waiting && origin == self.start_origin(id) {
                    let at = (self.active + 1).min(self.tabs.len());
                    self.add_opened_tab(o, None, None, at, cx);
                    self.save_tabs(cx);
                } else if self.tabs_on(o.id).is_empty() {
                    self.let_go_repo(crate::tabs::new_tab_state_id(), o.id);
                    self.stop_watching(o.id);
                }
            }
            return self.drop_idle_connections(cx);
        }
        let Some(f) = self.remote_form_mut(id) else { return };
        f.busy = None;
        f.task = None;
        f.key = None;
        let transport = fields.transport;
        match result {
            Ok(Ok(Started::Listed(v))) => {
                f.browser = Some(Browser { key, label, listing: Some(listing_of(&v)), error: None });
            }
            Ok(Ok(Started::Opened(o))) => {
                let follows = f.follows;
                let saved = fields.saved(&o.path, chrono::Utc::now().timestamp());
                self.update_profile(move |p| remember_connection(p, saved), cx);
                if let Some(s) = self.tabs.iter().position(|t| t.id == id) {
                    let was = self.tabs.remove(s);
                    // One that waited opens where it is, read once it's shown; asked for in the form, it's the one shown.
                    let behind = was.reconnect.is_some() && s != self.active;
                    if behind {
                        self.asked_infos = false;
                    } else {
                        self.active = s;
                    }
                    self.add_tab_on(o, was.alias, Some(was.state_id), s, behind, cx);
                    self.save_tabs(cx);
                }
                if !follows {
                    self.connect_others(&key, cx);
                }
                self.drop_idle_connections(cx);
            }
            Ok(Err(e)) => {
                let typed = failed.lock().unwrap_or_else(|e| e.into_inner()).take();
                match typed {
                    Some(BootError::NoExec { folder }) => f.no_exec = Some(folder),
                    Some(b) => f.error = Some(boot_error_text(&b, transport)),
                    None => f.error = Some(e.message),
                }
                self.drop_idle_connections(cx);
            }
            // Cancelled.
            Err(_) => self.drop_idle_connections(cx),
        }
        cx.notify();
    }

    /// Cancel: the start in progress stops (its ssh or docker ends with it).
    pub(crate) fn cancel_remote(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(f) = self.remote_form_mut(id) else { return };
        if let Some(task) = f.task.take() {
            task.abort();
        }
        f.busy = None;
        f.key = None;
        f.attempt += 1;
        self.drop_idle_connections(cx);
        cx.notify();
    }

    /// The browser goes into `path`, through its connection.
    pub(crate) fn remote_list(&mut self, id: u32, path: String, cx: &mut Context<Self>) {
        let Some((key, label)) =
            self.remote_form_mut(id).and_then(|f| f.browser.as_ref().map(|b| (b.key.clone(), b.label.clone())))
        else {
            return;
        };
        let Some(conn) = self.api.connection(&key) else {
            if let Some(b) = self.remote_form_mut(id).and_then(|f| f.browser.as_mut()) {
                b.error = Some(format!("Not connected to {label} any more"));
            }
            return cx.notify();
        };
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.list_folders(&conn, path).await });
        #[cfg(test)]
        let read = std::future::ready(self.rt.block_on(read));
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| {
                let Some(b) = this.remote_form_mut(id).and_then(|f| f.browser.as_mut()) else { return };
                match answer {
                    Ok(Ok(v)) => {
                        b.listing = Some(listing_of(&v));
                        b.error = None;
                    }
                    Ok(Err(e)) => b.error = Some(e.message),
                    Err(e) => b.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// "Use this folder": the browser's folder becomes the path.
    pub(crate) fn pick_remote_folder(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(f) = self.remote_form_mut(id) else { return };
        let listing = f.browser.as_ref().and_then(|b| b.listing.as_ref()).filter(|l| !l.drives());
        let Some(path) = listing.map(|l| l.path.clone()) else { return };
        let input = f.path.clone();
        f.browser = None;
        input.update(cx, |i, cx| i.set_text(&path, cx));
        if let Some(handle) = self.remote_form_mut(id).map(|f| f.stop("connect", cx)) {
            self.focus_next_frame = Some(handle);
        }
        cx.notify();
    }

    pub(crate) fn close_remote_browser(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(f) = self.remote_form_mut(id) {
            f.browser = None;
        }
        self.drop_idle_connections(cx);
        cx.notify();
    }

    /// The `noexec` question's answer: `~/.cache/gitvolt-agent/`, then the same start again.
    pub(crate) fn use_cache_folder(&mut self, id: u32, cx: &mut Context<Self>) {
        self.retry_with_fallback(id, "cache".into(), cx);
    }

    /// The `noexec` question's other answer: the folder the user named.
    pub(crate) fn use_named_folder(&mut self, id: u32, cx: &mut Context<Self>) {
        let windows = self.api.windows_remotes();
        let Some(f) = self.remote_form_mut(id) else { return };
        // A container is Linux.
        let Some(named) = agent_folder(f.named.read(cx).text(), windows && f.transport == RemoteTransport::Ssh) else {
            f.error = Some("The folder must be an absolute path on the remote".into());
            return cx.notify();
        };
        self.retry_with_fallback(id, named, cx);
    }

    fn retry_with_fallback(&mut self, id: u32, folder: String, cx: &mut Context<Self>) {
        let Some(f) = self.remote_form_mut(id) else { return };
        f.fallback = Some(folder);
        f.no_exec = None;
        f.error = None;
        f.follows = false;
        let browse = f.want_browse;
        self.start_remote(id, browse, cx);
    }

    /// SSH, Docker or Podman.
    pub(crate) fn set_remote_transport(&mut self, id: u32, t: RemoteTransport, cx: &mut Context<Self>) {
        let Some(f) = self.remote_form_mut(id) else { return };
        if f.transport == t {
            return;
        }
        f.transport = t;
        f.error = None;
        f.no_exec = None;
        f.fallback = None;
        f.browser = None;
        if t != RemoteTransport::Ssh && !f.containers.contains_key(&t) {
            self.list_containers(id, t, cx);
        }
        self.drop_idle_connections(cx);
        cx.notify();
    }

    /// A suggestion taken: the field gets it, with the options last used there.
    pub(crate) fn take_remote_suggestion(&mut self, id: u32, value: String, cx: &mut Context<Self>) {
        let profile = self.profile.clone();
        let Some(f) = self.remote_form_mut(id) else { return };
        let transport = f.transport;
        let input = if transport == RemoteTransport::Ssh { f.host.clone() } else { f.container.clone() };
        input.update(cx, |i, cx| i.set_text(&value, cx));
        let Some(f) = self.remote_form_mut(id) else { return };
        f.error = None;
        f.no_exec = None;
        f.fallback = None;
        if let Some(saved) = saved_for(&profile, transport, &value) {
            f.keep = saved["keep"].as_bool().unwrap_or(true);
            match saved["folder"].as_str().unwrap_or("tmp") {
                "tmp" => f.folder = FolderPick::Tmp,
                "runtime" => f.folder = FolderPick::Runtime,
                other => f.fallback = Some(other.to_string()),
            }
        }
        cx.notify();
    }

    /// A saved connection's row: the form takes it on and connects.
    pub(crate) fn open_saved_connection(&mut self, id: u32, saved: Value, cx: &mut Context<Self>) {
        self.fill_remote(id, &saved, cx);
        self.connect_remote(id, cx);
    }

    /// Forget: the connection's saved settings go.
    pub(crate) fn forget_remote_connection(&mut self, saved: Value, cx: &mut Context<Self>) {
        self.update_profile(move |p| forget_connection(p, &saved), cx);
    }

    /// `~/.ssh/config`'s hosts, read once for the form (read only).
    pub(crate) fn load_ssh_hosts(&mut self, id: u32, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let Some(home) = gitvolt_core::paths::home_dir() else { return };
        let read = self.rt.spawn_blocking(move || std::fs::read_to_string(home.join(".ssh").join("config")));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(text)) = read.await else { return };
            let hosts = ssh_config_hosts(&text);
            this.update(cx, |this, cx| {
                if let Some(f) = this.remote_form_mut(id) {
                    f.hosts = hosts;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The running containers, from `docker ps` (`podman ps`) when its CLI is there.
    fn list_containers(&mut self, id: u32, t: RemoteTransport, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let program = transport_name(t);
        let ps = self.rt.spawn(async move {
            let mut cmd = tokio::process::Command::new(program);
            cmd.args(["ps", "--format", "{{.Names}}"]).stdin(std::process::Stdio::null()).kill_on_drop(true);
            gitvolt_core::platform::process::no_window(cmd.as_std_mut());
            match tokio::time::timeout(PS_WAIT, cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => Ok(container_names(&String::from_utf8_lossy(&out.stdout))),
                Ok(Ok(out)) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err(format!("{program} ps took too long")),
            }
        });
        cx.spawn(async move |this, cx| {
            let listed = ps.await.unwrap_or_else(|e| Err(e.to_string()));
            this.update(cx, |this, cx| {
                if let Some(f) = this.remote_form_mut(id) {
                    f.containers.insert(
                        t,
                        listed.map(|mut l| {
                            l.truncate(MAX_SUGGESTIONS);
                            l
                        }),
                    );
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Close connection (`key`: `backend::Connection::key`): its tabs close, and its agent ends (removing itself unless
    /// the connection keeps it).
    pub(crate) fn close_connection(&mut self, key: String, cx: &mut Context<Self>) {
        let ids: Vec<String> =
            self.tabs.iter().filter(|t| t.conn.as_deref() == Some(key.as_str())).map(|t| t.state_id.clone()).collect();
        let was = self.tabs.get(self.active).map(|t| t.state_id.clone());
        self.drop_tabs(&ids, [was, None], false, cx);
        for s in self.tabs.iter_mut().filter_map(|t| t.open_screen.as_mut()) {
            if s.remote.browser.as_ref().is_some_and(|b| b.key == key) {
                s.remote.browser = None;
            }
        }
        if self.tabs.is_empty() {
            self.open_blank_tab(cx);
        }
        self.close_connections(vec![key], cx);
        cx.notify();
    }

    /// Reconnect, on a lost connection.
    pub(crate) fn reconnect_remote(&mut self, key: &str, cx: &mut Context<Self>) {
        self.api.reconnect(key);
        cx.notify();
    }

    /// Lets go of the connections nothing uses: no tab on them, no Open tab browsing or connecting through them.
    pub(crate) fn drop_idle_connections(&mut self, cx: &mut Context<Self>) {
        let mut used: HashSet<String> =
            self.tabs.iter().filter_map(|t| t.conn.as_ref().map(|r| r.to_string())).collect();
        for f in self.tabs.iter().filter_map(|t| t.open_screen.as_ref()).map(|s| &s.remote) {
            used.extend(f.browser.as_ref().map(|b| b.key.clone()));
            used.extend(f.key.clone());
        }
        let idle: Vec<String> = self.api.keys().into_iter().filter(|k| !used.contains(k)).collect();
        if !idle.is_empty() {
            self.close_connections(idle, cx);
        }
    }

    fn close_connections(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let closed = self.rt.spawn(async move {
            for key in keys {
                api.close(&key).await;
            }
        });
        #[cfg(test)]
        let _ = self.rt.block_on(closed);
        #[cfg(not(test))]
        drop(closed);
        cx.notify();
    }
}

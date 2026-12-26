//! The Open screen's GitVolt handlers: the profile's recents and folders, Open tabs, scanning, picking a folder, cloning.

use super::{
    OPEN_TAB_IDS, OpenScreen, OpenView, add_recent, clone_dest_problem, clone_url_problem, repo_name_from_url,
    repos_folders, scanned_of,
};
use crate::app::{GitVolt, Tab};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

impl GitVolt {
    /// The profile, once at the start, and what its readers wait for.
    pub(crate) fn load_state(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(Request::LoadState).await });
        cx.spawn(async move |this, cx| {
            let state = match crate::app::answer(read.await) {
                Ok(state) => state,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.boot_error = Some(error);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                this.profile = state["profile"].clone();
                this.settings = state["settings"].clone();
                this.profiles = state["profiles"].clone();
                this.colours_cache.borrow_mut().clear();
                this.apply_profile_layout();
                this.settings_changed(cx);
                let opened: Vec<(String, String)> = std::mem::take(&mut this.pending_recent);
                for (path, name) in opened {
                    this.note_recent(&path, &name);
                }
                this.refresh_open_tabs(cx);
                if !this.state_loaded {
                    this.state_loaded = true;
                    this.check_last_run(cx);
                    let path = this.start_path.take();
                    this.restore_tabs(path, cx);
                }
                // What was read before the profile knew its preset and pin.
                let repos: Vec<u32> = this.tabs.iter().filter(|t| !t.is_open_tab()).map(|t| t.id).collect();
                for repo in repos {
                    if this.graph_options(repo) != (None, None) {
                        this.reload(repo, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A change to the profile, saved at once. The web UI saves through `saveProfile` too.
    pub(crate) fn update_profile(&mut self, change: impl FnOnce(&mut Value), cx: &mut Context<Self>) {
        drop(self.save_profile_now(change, cx));
    }

    /// `update_profile`, with the save to wait for: what reads the profile in the core next goes after it.
    pub(crate) fn save_profile_now(
        &mut self,
        change: impl FnOnce(&mut Value),
        cx: &mut Context<Self>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if self.profile.is_null() {
            return None;
        }
        change(&mut self.profile);
        self.colours_cache.borrow_mut().clear();
        self.sync_side_prefs(cx);
        let body = crate::write::call("saveProfile", json!({ "profile": self.profile }));
        cx.notify();
        if cfg!(test) {
            return None;
        }
        let api = self.api.clone();
        Some(self.rt.spawn(async move {
            if let Ok(req) = crate::write::request_of(body) {
                api.dispatch(req).await.ok();
            }
        }))
    }

    /// A repository opened: it heads the recent list.
    pub(crate) fn note_recent(&mut self, path: &str, name: &str) {
        if self.profile.is_null() {
            return self.pending_recent.push((path.to_string(), name.to_string()));
        }
        let now = chrono::Utc::now().timestamp();
        add_recent(&mut self.profile, path, name, now);
        let body = crate::write::call("saveProfile", json!({ "profile": self.profile }));
        if !cfg!(test) {
            let api = self.api.clone();
            self.rt.spawn(async move {
                if let Ok(req) = crate::write::request_of(body) {
                    api.dispatch(req).await.ok();
                }
            });
        }
    }

    pub(crate) fn next_open_id(&mut self) -> u32 {
        self.open_tabs_made += 1;
        OPEN_TAB_IDS + self.open_tabs_made
    }

    /// A new tab on the Open Repository screen, after the active one.
    pub(crate) fn open_blank_tab(&mut self, cx: &mut Context<Self>) -> u32 {
        let at = if self.tabs.is_empty() { 0 } else { (self.active + 1).min(self.tabs.len()) };
        self.open_blank_tab_at(at, cx)
    }

    /// After the active tab, or at `at` (the strip's empty space asks for the end).
    fn open_blank_tab_or_at(&mut self, at: Option<usize>, cx: &mut Context<Self>) -> u32 {
        match at {
            Some(at) => self.open_blank_tab_at(at, cx),
            None => self.open_blank_tab(cx),
        }
    }

    /// An Open tab at `at` in the strip, made the active one.
    pub(crate) fn open_blank_tab_at(&mut self, at: usize, cx: &mut Context<Self>) -> u32 {
        let tab = self.new_open_tab(cx);
        let id = tab.id;
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.active = at;
        self.fill_open_tab(id, cx);
        id
    }

    /// An Open tab, not in the strip yet.
    pub(crate) fn new_open_tab(&mut self, cx: &mut Context<Self>) -> Tab {
        let id = self.next_open_id();
        let mut tab = Tab::new(id, "Open repository".into(), cx);
        let mut screen = OpenScreen::new(id, cx);
        screen.view = self.open_view;
        tab.open_screen = Some(Box::new(screen));
        tab
    }

    /// Reads what the page of Open tab `id` lists.
    pub(crate) fn fill_open_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        self.refresh_open_tabs(cx);
        self.load_ssh_hosts(id, cx);
        cx.notify();
    }

    /// `file.clone`: a new Open tab with the keyboard in its URL.
    pub(crate) fn open_clone_tab(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        let id = self.open_blank_tab_or_at(at, cx);
        self.show_open_view(id, OpenView::Repositories, cx);
        if let Some(handle) = self.open_tab(id).map(|s| s.url.read(cx).focus.clone()) {
            self.focus_next_frame = Some(handle);
        }
    }

    /// `file.openRemote`: a new Open tab with the keyboard in its remote form's SSH host, or while remote repositories
    /// are off, on the Remote box's "Download and enable".
    pub(crate) fn open_remote_form_tab(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        let id = self.open_blank_tab_or_at(at, cx);
        self.show_open_view(id, OpenView::Repositories, cx);
        let on = self.remote_enabled();
        let handle = self.open_tab_mut(id).map(|s| match on {
            true => s.remote.host.read(cx).focus.clone(),
            false => s.remote.stop("enable", cx),
        });
        if let Some(handle) = handle {
            self.focus_next_frame = Some(handle);
        }
    }

    pub(super) fn show_open_view(&mut self, id: u32, view: OpenView, cx: &mut Context<Self>) {
        if let Some(s) = self.open_tab_mut(id) {
            s.view = view;
        }
        cx.notify();
    }

    /// A press on one of the page's tabs: the next page opens on it too.
    pub(super) fn choose_open_view(&mut self, id: u32, view: OpenView, cx: &mut Context<Self>) {
        self.open_view = view;
        self.save_layout();
        self.show_open_view(id, view, cx);
    }

    pub(super) fn open_tab(&self, id: u32) -> Option<&OpenScreen> {
        self.tabs.iter().find(|t| t.id == id)?.open_screen.as_deref()
    }

    pub(super) fn open_tab_mut(&mut self, id: u32) -> Option<&mut OpenScreen> {
        self.tabs.iter_mut().find(|t| t.id == id)?.open_screen.as_deref_mut()
    }

    pub(super) fn notify_open(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// The banner's suggestion and the scans of Open tabs that haven't their directories' repositories.
    fn refresh_open_tabs(&mut self, cx: &mut Context<Self>) {
        if self.profile.is_null() || cfg!(test) {
            return;
        }
        let folders = repos_folders(&self.profile);
        let want: Vec<u32> = self
            .tabs
            .iter()
            .filter(|t| !t.opening)
            .filter(|t| t.open_screen.as_ref().is_some_and(|s| s.repos.is_none() || s.scanned != folders))
            .map(|t| t.id)
            .collect();
        for id in want {
            self.scan_repos(id, false, cx);
        }
        if self.profile["reposFolder"].is_null()
            && self.tabs.iter().any(|t| t.open_screen.as_ref().is_some_and(|s| s.suggestion.is_none()))
        {
            let api = self.api.clone();
            let read = self.rt.spawn(async move { api.dispatch(Request::SuggestReposFolder).await });
            cx.spawn(async move |this, cx| {
                let Ok(Ok(v)) = read.await else { return };
                let Some(found) = v.as_str().map(str::to_string) else { return };
                this.update(cx, |this, cx| {
                    for s in this.tabs.iter_mut().filter_map(|t| t.open_screen.as_mut()) {
                        s.suggestion = Some(found.clone());
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    pub(super) fn scan_repos(&mut self, id: u32, refresh: bool, cx: &mut Context<Self>) {
        let folders = repos_folders(&self.profile);
        let Some(screen) = self.open_tab_mut(id) else { return };
        screen.scan_error = None;
        screen.scanned = folders.clone();
        if folders.is_empty() {
            screen.repos = Some(Vec::new());
            return cx.notify();
        }
        if !refresh {
            screen.repos = None;
        }
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let roots = folders.clone();
        let read = self.rt.spawn(async move { api.dispatch(Request::ScanFolders { roots, refresh }).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| {
                let Some(screen) = this.open_tab_mut(id) else { return };
                if screen.scanned != folders {
                    return;
                }
                match answer {
                    Ok(Ok(v)) => screen.repos = Some(scanned_of(&v)),
                    Ok(Err(e)) => {
                        screen.repos = Some(Vec::new());
                        screen.scan_error = Some(e.message);
                    }
                    Err(e) => {
                        screen.repos = Some(Vec::new());
                        screen.scan_error = Some(e.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The directory picker. `start` is where it opens; a script answers it with `pickfolder <path>` (`bench.rs`), so no
    /// flow ever drives a real dialog.
    pub(crate) fn pick_folder(
        &mut self,
        start: Option<String>,
        then: impl FnOnce(&mut GitVolt, Option<String>, &mut Context<GitVolt>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(answer) = self.script_folder.take() {
            return then(self, Some(answer), cx);
        }
        // A script never opens a real dialog on whoever's desktop it runs.
        if crate::hook("GITVOLT_SCRIPT").is_some() {
            return then(self, None, cx);
        }
        let _ = start;
        let picked =
            cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let answer = picked.await;
            let path = match &answer {
                Ok(Ok(Some(paths))) => paths.first().map(|p| p.to_string_lossy().into_owned()),
                _ => None,
            };
            this.update(cx, |this, cx| {
                // No desktop portal: nothing would open, and a click that does nothing says nothing.
                if let Ok(Err(e)) = &answer {
                    this.show_toast(format!("The folder dialog isn't available: {e}"), cx);
                }
                then(this, path, cx);
            })
            .ok();
        })
        .detach();
    }

    /// `open`: a path from this Open tab: the tab becomes the repository, or stays with the error.
    pub(super) fn open_from(&mut self, id: u32, path: String, cx: &mut Context<Self>) {
        if let Some(s) = self.open_tab_mut(id) {
            s.error = None;
            s.failed_recent = None;
        }
        self.open_in(path, Some(id), cx);
    }

    /// Couldn't open it: the Open tab says why; with no Open tab asking, a toast.
    pub(crate) fn open_failed(&mut self, id: Option<u32>, path: &str, message: String, cx: &mut Context<Self>) {
        let recent = self.profile["recent"].as_array().is_some_and(|l| l.iter().any(|r| r["path"] == path));
        match id.and_then(|id| self.open_tab_mut(id)) {
            Some(s) => {
                s.error = Some(message);
                s.failed_recent = recent.then(|| path.to_string());
                self.refresh_open_tabs(cx);
            }
            None => crate::ui::toast::show_with(
                message,
                crate::ui::toast::Options { error: true, ..Default::default() },
                cx,
            ),
        }
        cx.notify();
    }

    pub(super) fn clone_url_changed(&mut self, id: u32, cx: &mut Context<Self>) {
        let folder = self.profile["reposFolder"].as_str().map(str::to_string);
        let Some(s) = self.open_tab_mut(id) else { return };
        if !s.dest_edited {
            let (url, dest) = (s.url.clone(), s.dest.clone());
            let name = repo_name_from_url(url.read(cx).text());
            let text = match (&folder, name.is_empty()) {
                (Some(f), false) => crate::os_path::join_path(f, &name),
                _ => String::new(),
            };
            dest.update(cx, |d, cx| d.set_text(&text, cx));
        }
        cx.notify();
    }

    pub(super) fn clone_dest_changed(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(s) = self.open_tab_mut(id) {
            s.dest_edited = true;
        }
        cx.notify();
    }

    /// `submit`: runs the clone; what's cloned opens in this tab, or in its own if this one's gone by then.
    pub(super) fn start_clone(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(s) = self.open_tab_mut(id) else { return };
        let (url, dest) = (s.url.read(cx).text().trim().to_string(), s.dest.read(cx).text().trim().to_string());
        if s.busy
            || url.is_empty()
            || dest.is_empty()
            || clone_url_problem(&url).is_some()
            || clone_dest_problem(&dest).is_some()
        {
            return;
        }
        s.busy = true;
        s.clone_error = None;
        s.cloning_to = Some(dest.clone());
        let (a, b) = (s.url.clone(), s.dest.clone());
        a.update(cx, |i, cx| i.set_disabled(true, cx));
        b.update(cx, |i, cx| i.set_disabled(true, cx));
        cx.notify();
        if cfg!(test) {
            self.sent.borrow_mut().push(crate::write::call("clone", json!({ "url": url, "dest": dest })));
            return;
        }
        let api = self.api.clone();
        let done = self.rt.spawn(async move { api.dispatch(Request::Clone { url, dest }).await });
        cx.spawn(async move |this, cx| {
            let answer = done.await;
            this.update(cx, |this, cx| {
                if let Some(s) = this.open_tab_mut(id) {
                    s.busy = false;
                    s.cloning_to = None;
                    let (a, b) = (s.url.clone(), s.dest.clone());
                    a.update(cx, |i, cx| i.set_disabled(false, cx));
                    b.update(cx, |i, cx| i.set_disabled(false, cx));
                }
                match answer {
                    Ok(Ok(repo)) => {
                        let path = repo["path"].as_str().unwrap_or_default().to_string();
                        let here = this.open_tab(id).is_some().then_some(id);
                        this.open_in(path, here, cx);
                    }
                    Ok(Err(e)) => {
                        use gitvolt_core::error::GbErrorKind::*;
                        let text = match e.kind {
                            AuthFailed => "Authentication failed or was cancelled".to_string(),
                            Cancelled => "Clone cancelled".to_string(),
                            _ => e.message,
                        };
                        if let Some(s) = this.open_tab_mut(id) {
                            s.clone_error = Some(text);
                        }
                    }
                    Err(e) => {
                        if let Some(s) = this.open_tab_mut(id) {
                            s.clone_error = Some(e.to_string());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn set_repos_folders(&mut self, id: u32, next: Vec<String>, cx: &mut Context<Self>) {
        self.update_profile(move |p| p["reposFolders"] = json!(next), cx);
        self.scan_repos(id, false, cx);
    }

    /// The banner's choice: the default directory, and the first scanned.
    pub(super) fn set_default_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.update_profile(
            move |p| {
                let mut folders = repos_folders(p);
                if !folders.contains(&path) {
                    folders.push(path.clone());
                }
                p["reposFolder"] = json!(path);
                p["reposFolders"] = json!(folders);
            },
            cx,
        );
        self.refresh_open_tabs(cx);
    }
}

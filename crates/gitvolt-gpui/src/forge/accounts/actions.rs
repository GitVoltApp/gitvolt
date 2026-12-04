//! The Accounts page's handlers on `GitVolt`: load, the add form and its host check, sign in, and remove.

use super::{
    AccountView, AfterAsk, Form, RepoSeen, Suggestion, askable, default_host, removal_effects, repo_accounts_of,
};
use crate::app::{GitVolt, core_repo};
use crate::forge::text::{bare_host, detect_host_kind, effective_kind, kind_of};
use crate::ui::arm;
use crate::ui::input::{InputEvent, TextInput};
use gitvolt_core::api::Request;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::accounts::ForgeAccount;
use gitvolt_core::redact::Secret;
use gitvolt_core::settings::RepoSettings;
use gpui::prelude::*;
use gpui::*;
use std::collections::BTreeMap;

impl GitVolt {
    fn accounts_reload(&mut self, keep_error: bool, cx: &mut Context<Self>) {
        self.forge_ask::<Vec<AccountView>>(Request::ForgeAccounts, cx, move |v, answer, _| {
            let ui = &mut v.settings_ui.accounts;
            match answer {
                Ok(list) => {
                    ui.list = Some(list);
                    if !keep_error {
                        ui.error = None;
                    }
                }
                Err(e) => ui.error = Some(e),
            }
        });
    }

    /// The page shows: its list, read again.
    pub(super) fn accounts_page_shown(&mut self, cx: &mut Context<Self>) {
        if !self.settings_ui.accounts.asked {
            self.settings_ui.accounts.asked = true;
            self.accounts_reload(false, cx);
        }
    }

    /// An account was added or removed: avatars and pollers ask again (what the core answers depends on the accounts).
    fn accounts_changed(&mut self, cx: &mut Context<Self>) {
        self.accounts_reload(false, cx);
        self.reset_avatars(cx);
        self.forge_accounts_changed(cx);
        self.settings_ui.accounts.repo_asked = None;
    }

    /// The profile's accounts and those the active repository can use, read once while its page shows (web: `useRepoAccounts`).
    pub(crate) fn repo_accounts_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()).map(|t| core_repo(t.id)) else {
            return;
        };
        if self.settings_ui.accounts.repo_asked == Some(repo) || cfg!(test) {
            return;
        }
        self.settings_ui.accounts.repo_asked = Some(repo);
        let (api, rt) = (self.api.clone(), self.rt.clone());
        cx.spawn(async move |this, cx| {
            let all = crate::forge::ask::<Vec<AccountView>>(api.clone(), rt.clone(), Request::ForgeAccounts).await;
            let projects = crate::forge::ask::<crate::forge::store::RepoProjects>(
                api,
                rt,
                Request::ForgeRepoProjects { repo, refresh: false },
            )
            .await;
            let (Ok(all), Ok(projects)) = (all, projects) else { return };
            let seen = RepoSeen { mine: repo_accounts_of(&all, &projects), all };
            this.update(cx, |v, cx| {
                v.settings_ui.accounts.repo_seen.insert(repo, seen);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What the active repository has to choose from, as last read.
    pub(crate) fn repo_accounts_seen(&self) -> Option<&RepoSeen> {
        let t = self.tabs.get(self.active).filter(|t| !t.is_open_tab())?;
        self.settings_ui.accounts.repo_seen.get(&core_repo(t.id))
    }

    /// The repository's chosen account, once it's saved: which account asks the forge changed, avatars too (`repoField`'s `after`).
    pub(crate) fn forge_account_chosen(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let body = crate::write::call("saveProfile", serde_json::json!({ "profile": self.profile }));
        let api = self.api.clone();
        let saved = self.rt.spawn(async move {
            if let Ok(req) = crate::write::request_of(body) {
                api.dispatch(req).await.ok();
            }
        });
        cx.spawn(async move |this, cx| {
            saved.await.ok();
            this.update(cx, |v, cx| {
                v.reset_avatars(cx);
                v.forge_accounts_changed(cx);
                v.settings_ui.accounts.repo_asked = None;
                v.repo_accounts_wanted(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn accounts_open_form(&mut self, replacing: Option<ForgeAccount>, cx: &mut Context<Self>) {
        self.settings_ui.accounts.notice = None;
        let host_text = replacing.as_ref().map(|r| r.host.clone());
        let host = cx.new(|cx| {
            TextInput::new(cx).placeholder("gitlab.example.com").claim_escape().claim_arrows().enter_submits()
        });
        let token = cx.new(|cx| {
            TextInput::new(cx)
                .placeholder("Paste the personal access token")
                .secret(true)
                .claim_escape()
                .enter_submits()
        });
        if let Some(h) = &host_text {
            host.update(cx, |i, cx| {
                i.set_text(h, cx);
                i.set_disabled(true, cx);
            });
        }
        cx.subscribe(&host, |this, input, e: &InputEvent, cx| {
            let Some(form) = this.settings_ui.accounts.form.as_mut() else { return };
            match e {
                InputEvent::Changed => {
                    form.typed = Some(input.read(cx).text().to_string());
                    form.picked = None;
                    form.list_open = true;
                    form.cursor = 0;
                }
                InputEvent::Focused => form.list_open = true,
                InputEvent::Blurred => {
                    form.list_open = false;
                    this.accounts_ask(None, cx);
                }
                InputEvent::Arrow { down, .. } => {
                    let shown = this.accounts_shown_suggestions(cx).len();
                    let Some(form) = this.settings_ui.accounts.form.as_mut() else { return };
                    if *down {
                        form.list_open = true;
                        form.cursor = (form.cursor + 1).min(shown.saturating_sub(1));
                    } else {
                        form.cursor = form.cursor.saturating_sub(1);
                    }
                }
                InputEvent::Submit { .. } => {
                    let shown = this.accounts_shown_suggestions(cx);
                    let Some(form) = this.settings_ui.accounts.form.as_mut() else { return };
                    if form.list_open && shown.get(form.cursor).is_some() {
                        let h = shown[form.cursor].host.clone();
                        form.typed = Some(h);
                        form.picked = None;
                        form.list_open = false;
                    } else {
                        this.accounts_submit(cx);
                    }
                }
                InputEvent::Escape => this.accounts_escape(cx),
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&token, |this, _, e: &InputEvent, cx| {
            match e {
                InputEvent::Submit { .. } => this.accounts_submit(cx),
                InputEvent::Escape => this.accounts_escape(cx),
                _ => {}
            }
            cx.notify();
        })
        .detach();
        let picked = replacing.as_ref().map(|r| r.kind);
        self.settings_ui.accounts.form = Some(Form {
            replacing,
            host,
            token,
            typed: host_text,
            picked,
            asked: None,
            asking: None,
            opening: false,
            classic: false,
            busy: false,
            error: None,
            list_open: false,
            cursor: 0,
            after_ask: None,
            focused_once: false,
        });
        cx.notify();
    }

    pub(super) fn accounts_close_form(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.accounts.notice = None;
        if let Some(form) = self.settings_ui.accounts.form.take() {
            form.token.update(cx, |i, cx| i.set_text("", cx));
        }
        self.settings_ui.accounts.refocus_add = true;
        cx.notify();
    }

    /// Esc: the host list first, then the panel, before the Settings dialog sees it.
    fn accounts_escape(&mut self, cx: &mut Context<Self>) {
        let shown = !self.accounts_shown_suggestions(cx).is_empty();
        if let Some(form) = self.settings_ui.accounts.form.as_mut()
            && form.list_open
            && shown
        {
            form.list_open = false;
            return;
        }
        self.accounts_close_form(cx);
    }

    /// The open repository's forge hosts, each with where it came from; a host with an account stays: another user's token adds one.
    fn accounts_suggestions(&self) -> Vec<Suggestion> {
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return Vec::new() };
        let overrides = &self.profile["hostOverrides"];
        let mut out: Vec<Suggestion> = Vec::new();
        for r in tab.info["remotes"].as_array().into_iter().flatten() {
            let Some(host) = r["host"].as_str().filter(|h| !h.is_empty()) else { continue };
            if out.iter().any(|s| s.host == host)
                || effective_kind(host, r["hostKind"].as_str().unwrap_or("generic"), overrides) == "generic"
            {
                continue;
            }
            let name = r["name"].as_str().unwrap_or_default();
            out.push(Suggestion { host: host.to_string(), source: format!("{name} · {}", tab.repo_name) });
        }
        out
    }

    /// The host the form holds: what's typed, else the forge picked's first suggestion or its default.
    pub(super) fn accounts_host(&self) -> String {
        let Some(form) = self.settings_ui.accounts.form.as_ref() else { return String::new() };
        if let Some(t) = &form.typed {
            return t.clone();
        }
        let suggestions = self.accounts_suggestions();
        let overrides = &self.profile["hostOverrides"];
        match form.picked {
            None => suggestions.first().map_or(String::new(), |s| s.host.clone()),
            Some(picked) => suggestions
                .iter()
                .find(|s| kind_of(effective_kind(&s.host, detect_host_kind(&s.host), overrides)) == Some(picked))
                .map(|s| s.host.clone())
                .or_else(|| default_host(picked).map(str::to_string))
                .unwrap_or_default(),
        }
    }

    /// What the list shows (`HostCombobox`): a value that is itself a suggestion shows them all, to switch to another.
    pub(super) fn accounts_shown_suggestions(&self, _cx: &App) -> Vec<Suggestion> {
        let all = self.accounts_suggestions();
        let value = self.accounts_host();
        if all.iter().any(|s| s.host == value) {
            return if all.len() == 1 { Vec::new() } else { all };
        }
        let q = value.trim().to_lowercase();
        all.into_iter().filter(|s| q.is_empty() || s.host.to_lowercase().contains(&q)).collect()
    }

    /// `existing`: the accounts the host has: another user's token adds one, the same user's replaces theirs (the core knows once it's read the token).
    pub(super) fn accounts_existing(&self, bare: &str) -> Vec<ForgeAccount> {
        let Some(form) = self.settings_ui.accounts.form.as_ref() else { return Vec::new() };
        if form.replacing.is_some() || bare.is_empty() {
            return Vec::new();
        }
        self.settings_ui
            .accounts
            .list
            .iter()
            .flatten()
            .filter(|a| a.account.host == bare)
            .map(|a| a.account.clone())
            .collect()
    }

    /// The forge the form means now: picked, else what the host's name or its answer says, else GitLab.
    pub(super) fn accounts_kind(&self) -> ForgeKind {
        let Some(form) = self.settings_ui.accounts.form.as_ref() else { return ForgeKind::GitLab };
        if let Some(k) = form.picked {
            return k;
        }
        let bare = bare_host(&self.accounts_host());
        let overrides = &self.profile["hostOverrides"];
        let by_name =
            if bare.is_empty() { "generic" } else { effective_kind(&bare, detect_host_kind(&bare), overrides) };
        if let Some(k) = kind_of(by_name) {
            return k;
        }
        // The forge an account on this host already names.
        if let Some(a) = self.accounts_existing(&bare).first() {
            return a.kind;
        }
        form.asked.as_ref().filter(|a| a.0 == bare).and_then(|a| kind_of(&a.1)).unwrap_or(ForgeKind::GitLab)
    }

    pub(super) fn accounts_needs_ask(&self) -> bool {
        let Some(form) = self.settings_ui.accounts.form.as_ref() else { return false };
        let bare = bare_host(&self.accounts_host());
        let overrides = &self.profile["hostOverrides"];
        form.replacing.is_none()
            && form.picked.is_none()
            && self.accounts_existing(&bare).is_empty()
            && effective_kind(&bare, detect_host_kind(&bare), overrides) == "generic"
            && askable(&bare)
            && form.asked.as_ref().is_none_or(|a| a.0 != bare)
    }

    /// A host its name doesn't place is asked which forge it runs, no token, once it's settled: when the field is left, or
    /// when Create token or Add is clicked. Never while typing, so a half-typed host is never asked. `then` goes on after.
    fn accounts_ask(&mut self, then: Option<AfterAsk>, cx: &mut Context<Self>) {
        if !self.accounts_needs_ask() {
            if let Some(after) = then {
                self.accounts_continue(after, cx);
            }
            return;
        }
        let bare = bare_host(&self.accounts_host());
        let Some(form) = self.settings_ui.accounts.form.as_mut() else { return };
        if then.is_some() {
            form.after_ask = then;
        }
        if form.asking.as_deref() == Some(bare.as_str()) {
            return;
        }
        form.asking = Some(bare.clone());
        let host = bare.clone();
        self.forge_ask::<String>(Request::DetectForge { host: bare }, cx, move |v, answer, cx| {
            v.accounts_asked(host, answer, cx)
        });
    }

    pub(super) fn accounts_asked(&mut self, host: String, answer: Result<String, String>, cx: &mut Context<Self>) {
        let current = bare_host(&self.accounts_host());
        let Some(form) = self.settings_ui.accounts.form.as_mut() else { return };
        // Another host was asked since: this answer is stale.
        if form.asking.as_deref() != Some(host.as_str()) {
            return;
        }
        form.asking = None;
        form.asked = Some((host.clone(), answer.unwrap_or_else(|_| "generic".to_string())));
        match form.after_ask.take() {
            Some(after) if current == host => self.accounts_continue(after, cx),
            // The host changed while it was asked: the click was for another host, and ends.
            Some(AfterAsk::Submit) => form.busy = false,
            Some(AfterAsk::OpenPage) => form.opening = false,
            None => {}
        }
    }

    fn accounts_continue(&mut self, after: AfterAsk, cx: &mut Context<Self>) {
        match after {
            AfterAsk::OpenPage => {
                let (host, kind) = (self.accounts_host(), self.accounts_kind());
                let classic =
                    self.settings_ui.accounts.form.as_ref().is_some_and(|f| f.classic) && kind == ForgeKind::GitHub;
                self.forge_ask::<String>(Request::ForgeTokenPage { host, kind, classic }, cx, |v, answer, cx| {
                    let ok = answer.map(|url| {
                        let job_api = v.api.clone();
                        v.rt.spawn(async move { job_api.dispatch(Request::OpenUrl { url }).await });
                    });
                    if let Some(form) = v.settings_ui.accounts.form.as_mut() {
                        form.opening = false;
                        if let Err(e) = ok {
                            form.error = Some(e);
                        }
                    }
                    let _ = cx;
                });
            }
            AfterAsk::Submit => {
                let (host, kind) = (self.accounts_host(), self.accounts_kind());
                let Some(form) = self.settings_ui.accounts.form.as_ref() else { return };
                let text = form.token.read(cx).text().to_string();
                let account = form.replacing.as_ref().map(|a| a.id.clone());
                self.forge_ask::<AccountView>(
                    Request::AddForgeAccount { host, kind, token: Secret::new(text), account },
                    cx,
                    |v, answer, cx| {
                        match answer {
                            Ok(view) => {
                                if let Some(form) = v.settings_ui.accounts.form.as_mut() {
                                    form.busy = false;
                                }
                                // A token for a user who has an account replaced theirs: say so, as no row is added.
                                let updated = v
                                    .settings_ui
                                    .accounts
                                    .list
                                    .iter()
                                    .flatten()
                                    .any(|a| a.account.id == view.account.id);
                                v.accounts_close_form(cx);
                                v.accounts_changed(cx);
                                if updated {
                                    v.settings_ui.accounts.notice =
                                        Some(format!("Updated @{}'s token", view.account.user.username));
                                }
                            }
                            Err(e) => {
                                if let Some(form) = v.settings_ui.accounts.form.as_mut() {
                                    form.busy = false;
                                    form.error = Some(e);
                                }
                            }
                        }
                    },
                );
            }
        }
    }

    pub(super) fn accounts_submit(&mut self, cx: &mut Context<Self>) {
        let host = self.accounts_host();
        let Some(form) = self.settings_ui.accounts.form.as_mut() else { return };
        if host.is_empty() || form.busy || form.token.read(cx).text().trim().is_empty() {
            return;
        }
        form.busy = true;
        form.error = None;
        self.accounts_ask(Some(AfterAsk::Submit), cx);
    }

    pub(super) fn accounts_open_page(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.settings_ui.accounts.form.as_mut() else { return };
        if form.opening {
            return;
        }
        form.opening = true;
        self.accounts_ask(Some(AfterAsk::OpenPage), cx);
    }

    pub(super) fn accounts_remove(&mut self, account: ForgeAccount, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_ui.accounts.notice = None;
        let this = cx.weak_entity();
        let (host, id) = (account.host.clone(), account.id.clone());
        let who = format!("@{} on {host}", account.user.username);
        let repos: BTreeMap<String, RepoSettings> =
            serde_json::from_value(self.profile["repos"].clone()).unwrap_or_default();
        let effects = removal_effects(self.settings_ui.accounts.list.as_deref().unwrap_or_default(), &account, &repos);
        let mut req =
            arm::ArmRequest::danger(format!("Click again to remove {who}"), format!("Remove {who}?"), "Remove account");
        req.body = format!(
            "{}Its token is deleted from this computer. Revoke it on {host} too if you no longer need it.",
            if effects.is_empty() { String::new() } else { format!("{effects} ") }
        )
        .into();
        req.caption = (!effects.is_empty()).then(|| effects.into());
        let key = format!("account-remove:{id}");
        arm::request(
            req,
            arm::Origin::control(key),
            move |answer, _, cx| {
                if !answer.ok {
                    return;
                }
                this.update(cx, |v, cx| {
                    v.forge_ask::<serde_json::Value>(
                        Request::RemoveForgeAccount { host, account: Some(id) },
                        cx,
                        |v, answer, cx| match answer {
                            Ok(_) => {
                                // The button that had the keyboard is gone: the dialog's Esc still has to reach it.
                                v.focus_next_frame = v.settings_ui.focus.clone();
                                v.accounts_changed(cx);
                            }
                            // The list is read again, but the error stays to be read.
                            Err(e) => {
                                v.settings_ui.accounts.error = Some(e);
                                v.accounts_reload(true, cx);
                            }
                        },
                    );
                })
                .ok();
            },
            window,
            cx,
        );
    }

    pub(super) fn accounts_stop(&mut self, key: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.settings_ui
            .accounts
            .stops
            .entry(key.to_string())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }
}

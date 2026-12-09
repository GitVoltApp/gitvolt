//! The create flyout's handlers on `GitVolt`: open, load a route, keep the draft, submit, and the outcome.

use super::draft::{
    MrDraft, Route, create_request, default_target, draft_key, failure_text, fresh_draft, new_mr_url, parts_text,
    prune_drafts, pushed_as, slim, with_template,
};
use super::{CreateUi, NO_FORGE, SEQ, create_state};
use crate::app::{GitVolt, core_repo};
use crate::forge::text::{forge_name, host_name, mr_long_noun, mr_noun, mr_ref};
use crate::md::field::{FieldEvent, FieldOptions, MarkdownField};
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::input::{InputEvent, TextInput};
use gitvolt_core::api::Request;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::create::CreateContext;
use gitvolt_core::forge::types::{CreateMr, CreateOutcome, CreatePart, ForgeProject, ForgeUser, PartFailure};
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;
use std::rc::Rc;

impl GitVolt {
    fn read_mr_draft(&self, repo_path: &str, branch: &str) -> Option<MrDraft> {
        serde_json::from_value(self.prefs["mrDrafts"][draft_key(repo_path, branch).as_str()].clone()).ok()
    }

    fn write_mr_draft(&mut self, repo_path: &str, branch: &str, d: Option<&MrDraft>) {
        if !self.prefs["mrDrafts"].is_object() {
            self.prefs["mrDrafts"] = serde_json::json!({});
        }
        let key = draft_key(repo_path, branch);
        let now = crate::format::now();
        let Some(all) = self.prefs["mrDrafts"].as_object_mut() else { return };
        match d {
            Some(d) => {
                let mut v = serde_json::to_value(slim(d.clone())).unwrap_or_default();
                v["savedAt"] = serde_json::json!(now);
                all.insert(key, v);
                prune_drafts(all, now);
            }
            None => {
                all.remove(&key);
            }
        }
    }

    /// The repo's target, when `branch` may get an MR/PR there: not its default branch, and no open one already (web: `createTarget`).
    pub(crate) fn create_target(&self, branch: Option<&str>, chip: Option<&crate::model::Chip>) -> Option<ForgeKind> {
        let t = self.tabs.get(self.active)?;
        let f = &t.forge;
        let (kind, project, branch) = (f.kind?, f.project.as_ref()?, branch?);
        f.remote.as_ref()?;
        if project.default_branch.as_deref() == Some(branch) {
            return None;
        }
        let own = match chip {
            Some(c) => f.mr_for_chip(c).map(|m| m.0),
            None => {
                let upstream = t.local_branch(branch).and_then(|l| l.upstream);
                upstream.and_then(|u| f.by_ref.get(u.as_str()))
            }
        };
        if own.is_some_and(|m| {
            matches!(m.state, gitvolt_core::forge::types::MrState::Open | gitvolt_core::forge::types::MrState::Draft)
        }) {
            return None;
        }
        Some(kind)
    }

    /// Opens the branch's Create flyout: one flyout per tab, it replaces the open one.
    pub(crate) fn forge_open_create(&mut self, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let tab = t.id;
        let seq = SEQ.with(|s| {
            s.set(s.get() + 1);
            s.get()
        });
        let (remote, project, error) = (t.forge.remote.clone(), t.forge.project.clone(), t.forge.error.clone());
        t.forge.open_mr = None;
        // Tab's ring belongs to the flyout it was in: a new one starts without it.
        self.flyout_kb = None;
        let problem = match (&remote, &project) {
            (None, _) => Some(NO_FORGE.to_string()),
            (_, None) => Some(error.unwrap_or_else(|| NO_FORGE.to_string())),
            _ => None,
        };
        let heading =
            project.as_ref().map_or("Create MR/PR".to_string(), |p| format!("Create {}", mr_long_noun(p.kind)));
        let saved = self.read_mr_draft(&self.tabs[self.active].repo_path.clone(), &branch).is_some();
        let t = &mut self.tabs[self.active];
        t.create = Some(CreateUi {
            branch: branch.clone(),
            heading,
            problem: problem.clone(),
            choices: Vec::new(),
            route: None,
            loaded: None,
            good_route: None,
            ctx: None,
            draft: None,
            saved,
            busy: false,
            error: None,
            route_error: None,
            me: None,
            colors: HashMap::new(),
            title: None,
            description: None,
            stats: None,
            counting: true,
            commits: Vec::new(),
            commits_more: false,
            commits_open: false,
            stats_for: None,
            limits: None,
            template_arm: None,
            scroll: ScrollHandle::new(),
            seq,
            _keep: Vec::new(),
            save_task: None,
        });
        cx.notify();
        if problem.is_some() || cfg!(test) {
            return;
        }
        let (Some(remote), Some(project)) = (remote, project) else { return };
        let host = project.host.clone();
        let account_id = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.account_id.clone());
        let (api, rt) = (self.api.clone(), self.rt.clone());
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let mapped = crate::forge::ask::<crate::forge::store::RepoProjects>(
                api.clone(),
                rt.clone(),
                Request::ForgeRepoProjects { repo: core_repo(tab), refresh: false },
            )
            .await;
            let mapped: Vec<String> = match mapped {
                Ok(p) => p
                    .remotes
                    .iter()
                    .filter(|r| r.project.as_ref().is_some_and(|x| host_name(&x.host) == host_name(&host)))
                    .map(|r| r.remote.clone())
                    .collect(),
                Err(_) => vec![remote.clone()],
            };
            let accounts =
                crate::forge::ask::<Vec<crate::forge::accounts::AccountView>>(api, rt, Request::ForgeAccounts)
                    .await
                    .unwrap_or_default();
            // "Assign to me": the user of the account the repository uses for its target.
            let me = accounts.into_iter().find(|a| Some(&a.account.id) == account_id.as_ref()).map(|a| a.account.user);
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |v, cx| v.create_begin(tab, seq, remote, project, mapped, me, window, cx)).ok();
                })
                .ok();
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn create_begin(
        &mut self,
        tab: u32,
        seq: u64,
        remote: String,
        project: ForgeProject,
        mapped: Vec<String>,
        me: Option<ForgeUser>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(ui) = t.create.as_ref().filter(|u| u.seq == seq) else { return };
        let branch = ui.branch.clone();
        let names: Vec<String> = t.remote_groups().into_iter().map(|g| g.0).collect();
        let locals = t.locals();
        let pushed = pushed_as(locals.iter().find(|l| l.name == branch).and_then(|l| l.push_target.as_deref()), &names);
        let route = match self.read_mr_draft(&t.repo_path, &branch) {
            Some(d) => d.route(),
            None => {
                let stack = t.graph.as_ref().and_then(|g| {
                    let remotes: Vec<(String, Option<String>)> = names.iter().map(|n| (n.clone(), None)).collect();
                    let all = crate::stacks::detect_stacks(g, &crate::stacks::stack_base(g, &remotes)?);
                    crate::stacks::stack_for(&all, &branch, Some(g.head_branch.as_ref())).map(|s| s.branches.clone())
                });
                let pushed_of = |b: &str| {
                    pushed_as(locals.iter().find(|l| l.name == b).and_then(|l| l.push_target.as_deref()), &names)
                        .map(|p| p.1)
                };
                let target_branch =
                    default_target(&branch, stack.as_deref(), pushed_of, project.default_branch.as_deref());
                Route {
                    source_remote: pushed
                        .as_ref()
                        .filter(|p| mapped.contains(&p.0))
                        .map_or(remote.clone(), |p| p.0.clone()),
                    target_remote: remote.clone(),
                    target_branch,
                }
            }
        };
        let Some(ui) = self.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) else { return };
        ui.choices = mapped;
        ui.me = me;
        ui.route = Some(route);
        self.create_load_route(tab, window, cx);
    }

    /// The context for this route: an untouched draft is prefilled again; a saved one keeps its text.
    fn create_load_route(&mut self, tab: u32, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(ui) = t.create.as_ref() else { return };
        let Some(route) = ui.route.clone() else { return };
        let req = Request::ForgeCreateContext {
            repo: core_repo(tab),
            remote: route.target_remote.clone(),
            source_remote: route.source_remote.clone(),
            branch: ui.branch.clone(),
            target: route.target_branch.clone(),
        };
        let seq = ui.seq;
        self.forge_ask::<CreateContext>(req, cx, move |v, answer, cx| {
            let Some(t) = v.tabs.iter().find(|t| t.id == tab) else { return };
            let Some(ui) = t.create.as_ref().filter(|u| u.seq == seq && u.route.as_ref() == Some(&route)) else {
                return;
            };
            let (path, branch) = (t.repo_path.clone(), ui.branch.clone());
            let keep = v.read_mr_draft(&path, &branch);
            match answer {
                Ok(c) => {
                    let mut next = keep.map_or_else(|| fresh_draft(&c, &route), |d| d.on(&route));
                    if next.template.as_ref().is_some_and(|p| !c.templates.iter().any(|t| &t.path == p)) {
                        next.template = None;
                    }
                    let Some(ui) = v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) else {
                        return;
                    };
                    ui.ctx = Some(c);
                    ui.draft = Some(next);
                    ui.good_route = Some(route.clone());
                    ui.loaded = Some(route.clone());
                    v.create_ensure_fields(tab, cx);
                    v.create_recount(tab, cx);
                    v.create_load_limits(tab, cx);
                }
                Err(e) => {
                    let good = ui.good_route.clone();
                    let Some(good) = good else {
                        if let Some(ui) = v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) {
                            ui.problem = Some(e);
                        }
                        cx.notify();
                        return;
                    };
                    // A failed route change goes back to the route that worked, in state and in the saved draft.
                    if let Some(k) = keep {
                        v.write_mr_draft(&path, &branch, Some(&k.on(&good)));
                    }
                    let Some(ui) = v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) else {
                        return;
                    };
                    ui.draft = ui.draft.take().map(|d| d.on(&good));
                    ui.route_error =
                        Some(format!("Couldn't load {}/{}: {e}", route.target_remote, route.target_branch));
                    ui.route = Some(good.clone());
                    ui.loaded = Some(good);
                }
            }
            cx.notify();
        });
    }

    fn create_ensure_fields(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(kind) = t.forge.kind else { return };
        let Some(ui) = t.create.as_ref() else { return };
        if ui.title.is_some() {
            return;
        }
        let Some(d) = ui.draft.clone() else { return };
        let md =
            self.comment_md(core_repo(tab), crate::forge::mrview::link_env(t), crate::forge::mrview::flavor_of(kind));
        let people = self.create_people_source(tab);
        let opts = FieldOptions {
            md,
            label: "Description".into(),
            placeholder: "".into(),
            rows: 10,
            grow_preview: false,
            people: Some(people),
        };
        let (api, rt, retired) = (self.api.clone(), self.rt.clone(), self.retired_images.clone());
        let field = cx.new(|cx| MarkdownField::new(opts, api, rt, retired, cx));
        field.update(cx, |f, cx| f.set_text(&d.description, cx));
        let title = cx.new(|cx| TextInput::new(cx).spell_check(true));
        title.update(cx, |i, cx| i.set_text(&d.title, cx));
        let keep = vec![
            cx.subscribe(&field, move |v, f, e: &FieldEvent, cx| match e {
                FieldEvent::Submit { .. } => v.create_submit(tab, None, cx),
                FieldEvent::Changed => {
                    let text = f.read(cx).text(cx);
                    v.create_update(tab, cx, move |d| d.description = text);
                }
                FieldEvent::Blurred => v.create_flush(),
            }),
            cx.subscribe(&title, move |v, i, e: &InputEvent, cx| match e {
                InputEvent::Submit { ctrl: true, .. } => v.create_submit(tab, None, cx),
                InputEvent::Changed => {
                    let text = i.read(cx).text().to_string();
                    v.create_update(tab, cx, move |d| d.title = text);
                }
                // `onBlur={flushMrDrafts}`, as the description's.
                InputEvent::Blurred => v.create_flush(),
                _ => {}
            }),
        ];
        let focus = title.read(cx).focus.clone();
        let Some(ui) = self.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) else { return };
        ui.title = Some(title);
        ui.description = Some(field);
        ui._keep = keep;
        self.with_window(cx, move |window, cx| focus.focus(window, cx));
    }

    fn create_people_source(&self, tab: u32) -> crate::md::field::PeopleSource {
        let remote = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.remote.clone());
        let (api, rt) = (self.api.clone(), self.rt.clone());
        let search: Option<crate::md::field::PeopleSearch> = remote.map(|remote| {
            Rc::new(move |q: String, cx: &mut App| {
                let (api, rt, remote) = (api.clone(), rt.clone(), remote.clone());
                cx.spawn(async move |_| {
                    let users = crate::forge::ask::<Vec<ForgeUser>>(
                        api,
                        rt,
                        Request::ForgeSearchUsers { repo: core_repo(tab), remote, query: q },
                    )
                    .await
                    .unwrap_or_default();
                    users
                        .into_iter()
                        .map(|u| crate::md::complete::Person { id: u.id, username: u.username, name: u.name })
                        .collect()
                })
            }) as crate::md::field::PeopleSearch
        });
        crate::md::field::PeopleSource { participants: Vec::new(), search, avatar: None }
    }

    /// What the branch brings over its target: counted locally, its merge base, then the compare list; the commits from the
    /// loaded graph, else the core's walk.
    fn create_recount(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let target =
            t.locals().into_iter().find(|l| Some(&l.name) == t.create.as_ref().map(|u| &u.branch)).map(|l| l.target);
        let Some(ui) = t.create.as_mut() else { return };
        let (Some(tip), Some(route)) = (target, ui.route.clone()) else {
            ui.counting = false;
            return;
        };
        let base_ref = format!("refs/remotes/{}/{}", route.target_remote, route.target_branch);
        let key = (tip.clone(), base_ref.clone());
        if ui.stats_for.as_ref() == Some(&key) {
            return;
        }
        ui.stats_for = Some(key);
        ui.counting = true;
        let (api, rt, repo) = (self.api.clone(), self.rt.clone(), core_repo(tab));
        let api2 = api.clone();
        let job = rt.spawn(async move {
            let base = api.dispatch(Request::MergeBase { repo, a: base_ref, b: tip.clone() }).await.ok()?;
            let spec: gitvolt_core::diff::DiffSpec = serde_json::from_value(
                serde_json::json!({ "kind": "compare", "from": base.as_str()?, "to": tip.clone() }),
            )
            .ok()?;
            let list = api.dispatch(Request::FileList { repo, spec }).await.ok()?;
            Some((base.as_str()?.to_string(), tip, list))
        });
        cx.spawn(async move |this, cx| {
            use crate::forge::mrview::header::{graph_range, range_list};
            let answer = job.await.ok().flatten();
            let shown = this
                .update(cx, |v, _| {
                    let (base, tip, _) = answer.as_ref()?;
                    graph_range(v.tabs.iter().find(|t| t.id == tab)?, tip, base)
                })
                .ok()
                .flatten();
            let listed = match &answer {
                Some((base, tip, _)) => {
                    rt.spawn(range_list(api2, repo, base.clone(), tip.clone(), shown)).await.ok().flatten()
                }
                None => None,
            };
            this.update(cx, |v, cx| {
                let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) else { return };
                if let Some(ui) = t.create.as_mut() {
                    ui.counting = false;
                    (ui.commits, ui.commits_more) = listed.unwrap_or_default();
                    ui.stats = answer.map(|(_, _, l)| {
                        (
                            l["files"].as_array().map_or(0, |f| f.len() as u64),
                            l["added"].as_u64().unwrap_or(0),
                            l["deleted"].as_u64().unwrap_or(0),
                        )
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn create_load_limits(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(remote) = self
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .and_then(|t| t.create.as_ref())
            .and_then(|u| u.draft.as_ref())
            .map(|d| d.target_remote.clone())
        else {
            return;
        };
        self.forge_ask::<gitvolt_core::forge::types::PeopleLimits>(
            Request::ForgePeopleLimits { repo: core_repo(tab), remote },
            cx,
            move |v, answer, cx| {
                if let (Ok(l), Some(ui)) =
                    (answer, v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()))
                {
                    ui.limits = Some(l);
                    cx.notify();
                }
            },
        );
    }

    /// A change by the user: from now on it's a draft of its own, saved a moment after the last one.
    pub(super) fn create_update(&mut self, tab: u32, cx: &mut Context<Self>, change: impl FnOnce(&mut MrDraft)) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let path = t.repo_path.clone();
        let Some(ui) = t.create.as_mut() else { return };
        let Some(d) = ui.draft.as_mut() else { return };
        let before = d.clone();
        change(d);
        if *d == before {
            return;
        }
        let (branch, next) = (ui.branch.clone(), d.clone());
        ui.error = None;
        ui.saved = true;
        ui.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            this.update(cx, |v, _| v.save_layout()).ok();
        }));
        self.write_mr_draft(&path, &branch, Some(&next));
        cx.notify();
    }

    fn create_flush(&mut self) {
        self.save_layout();
    }

    pub(super) fn create_move(
        &mut self,
        tab: u32,
        change: impl FnOnce(&mut Route),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let path = t.repo_path.clone();
        let Some(ui) = t.create.as_mut() else { return };
        let Some(mut next) = ui.route.clone() else { return };
        change(&mut next);
        ui.route_error = None;
        ui.route = Some(next.clone());
        ui.draft = ui.draft.take().map(|d| d.on(&next));
        let (saved, branch, d) = (ui.saved, ui.branch.clone(), ui.draft.clone());
        if saved {
            self.write_mr_draft(&path, &branch, d.as_ref());
        }
        self.create_load_route(tab, window, cx);
        cx.notify();
    }

    pub(crate) fn forge_close_create(&mut self, tab: u32, cx: &mut Context<Self>) {
        self.create_flush();
        self.flyout_kb = None;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
            t.create = None;
        }
        cx.notify();
    }

    /// Discard draft arms in place first (web: `discardSaved`).
    pub(super) fn create_ask_discard(&mut self, tab: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) =
            self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.create.as_ref()).map(|u| u.branch.clone())
        else {
            return;
        };
        let mut req = ArmRequest::danger("Click again to discard the draft", "Discard this draft?", "Discard draft");
        req.body = format!("The title, description and choices for {branch} are deleted.").into();
        let weak = cx.weak_entity();
        arm::request(
            req,
            Origin::control("create-discard"),
            move |answer, _, cx| {
                if answer.ok {
                    weak.update(cx, |v, cx| v.create_discard(tab, cx)).ok();
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn create_discard(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let path = t.repo_path.clone();
        let Some(ui) = t.create.take() else { return };
        self.write_mr_draft(&path, &ui.branch, None);
        self.save_layout();
        cx.notify();
    }

    /// The split button's choice, kept in the draft, so a failed create offers the same again (web: `asDraft`).
    pub(super) fn create_submit(&mut self, tab: u32, as_draft: Option<bool>, cx: &mut Context<Self>) {
        if let Some(on) = as_draft {
            self.create_update(tab, cx, move |d| d.draft = on);
        }
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(ui) = t.create.as_ref() else { return };
        let (Some(d), Some(c)) = (ui.draft.clone(), ui.ctx.clone()) else { return };
        let state = create_state(t, ui, &d, &c);
        if ui.busy || state.blocked.is_some() {
            return;
        }
        let kind = c.project.kind;
        let req = create_request(&d, &c, &state.source_branch);
        let (seq, branch, path) = (ui.seq, ui.branch.clone(), t.repo_path.clone());
        if let Some(ui) = self.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) {
            ui.busy = true;
            ui.error = None;
            if let Some(i) = &ui.title {
                i.update(cx, |i, cx| i.set_disabled(true, cx));
            }
            if let Some(f) = &ui.description {
                f.update(cx, |f, cx| f.set_disabled(true, cx));
            }
        }
        cx.notify();
        let remote = d.target_remote.clone();
        let sent = d.clone();
        let (r2, req2) = (remote.clone(), req.clone());
        self.forge_ask::<CreateOutcome>(
            Request::ForgeCreateMr { repo: core_repo(tab), remote, req },
            cx,
            move |v, answer, cx| {
                let here =
                    v.tabs.iter().find(|t| t.id == tab).and_then(|t| t.create.as_ref()).is_some_and(|u| u.seq == seq);
                match answer {
                    Ok(out) => {
                        v.write_mr_draft(&path, &branch, None);
                        v.save_layout();
                        if here && let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) {
                            t.create = None;
                            v.flyout_kb = None;
                        }
                        v.create_show_outcome(
                            tab,
                            kind,
                            r2.clone(),
                            req2.clone(),
                            out.mr.number,
                            out.mr.web_url.clone(),
                            out.failed,
                            cx,
                        );
                        v.forge_written(tab, cx);
                    }
                    Err(e) => {
                        if here {
                            if let Some(ui) = v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) {
                                ui.busy = false;
                                ui.error = Some(e);
                                if let Some(i) = &ui.title {
                                    i.update(cx, |i, cx| i.set_disabled(false, cx));
                                }
                                if let Some(f) = &ui.description {
                                    f.update(cx, |f, cx| f.set_disabled(false, cx));
                                }
                            }
                        } else {
                            v.write_mr_draft(&path, &branch, Some(&sent));
                            v.save_layout();
                            let noun = mr_long_noun(kind);
                            crate::ui::toast::show_with(
                                format!("Couldn't create {noun} from {branch}: {e}; the draft is kept"),
                                crate::ui::toast::Options { warning: true, ..Default::default() },
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    /// "Created !12", or a sticky warning with a Retry for what failed (web: `showCreated`).
    #[allow(clippy::too_many_arguments)]
    fn create_show_outcome(
        &mut self,
        tab: u32,
        kind: ForgeKind,
        remote: String,
        req: CreateMr,
        number: u64,
        url: String,
        failed: Vec<PartFailure>,
        cx: &mut Context<Self>,
    ) {
        let r = mr_ref(kind, number);
        let weak = cx.weak_entity();
        let open = {
            let (w, u) = (weak.clone(), url.clone());
            crate::ui::toast::ToastAction {
                label: format!("Open {r}").into(),
                run: Rc::new(move |_: &mut Window, cx: &mut App| {
                    let u = u.clone();
                    w.update(cx, |v, _| v.forge_open_url(u)).ok();
                }),
            }
        };
        if failed.is_empty() {
            crate::ui::toast::show_with(
                format!("Created {r}"),
                crate::ui::toast::Options { actions: vec![open], ..Default::default() },
                cx,
            );
            return;
        }
        let parts: Vec<CreatePart> = failed.iter().map(|f| f.part).collect();
        let w = weak.clone();
        let retry = crate::ui::toast::ToastAction {
            label: "Retry".into(),
            run: Rc::new(move |_: &mut Window, cx: &mut App| {
                let (remote, req, url, parts) = (remote.clone(), req.clone(), url.clone(), parts.clone());
                w.update(cx, |v, cx| v.create_retry(tab, kind, remote, req, number, url, parts, cx)).ok();
            }),
        };
        crate::ui::toast::show_with(
            format!("{} {r} created; {}", mr_noun(kind), failure_text(&failed)),
            crate::ui::toast::Options { actions: vec![retry, open], sticky: true, warning: true, ..Default::default() },
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn create_retry(
        &mut self,
        tab: u32,
        kind: ForgeKind,
        remote: String,
        req: CreateMr,
        number: u64,
        url: String,
        parts: Vec<CreatePart>,
        cx: &mut Context<Self>,
    ) {
        crate::ui::toast::show_with("Retrying…", crate::ui::toast::Options { sticky: true, ..Default::default() }, cx);
        let (r2, req2, p2) = (remote.clone(), req.clone(), parts.clone());
        self.forge_ask::<Vec<PartFailure>>(
            Request::ForgeCompleteCreate { repo: core_repo(tab), remote, number, req, parts },
            cx,
            move |v, answer, cx| {
                let still = answer
                    .unwrap_or_else(|e| p2.iter().map(|p| PartFailure { part: *p, message: e.clone() }).collect());
                if still.is_empty() {
                    crate::ui::toast::show(format!("Added {} to {}", parts_text(&p2), mr_ref(kind, number)), cx);
                } else {
                    v.create_show_outcome(tab, kind, r2.clone(), req2.clone(), number, url.clone(), still, cx);
                }
                v.forge_written(tab, cx);
            },
        );
    }

    /// The push toast's link, for a branch this push created on a remote of the target's forge.
    pub(crate) fn push_create_link(
        &self,
        b: &crate::sync::LocalBranch,
        created: bool,
        remote: &str,
        up_to_date: bool,
        cx: &mut Context<Self>,
    ) -> Vec<crate::ui::toast::ToastAction> {
        if !created
            || up_to_date
            || !self.tabs.get(self.active).is_some_and(|t| t.forge.mapped.iter().any(|m| m == remote))
        {
            return Vec::new();
        }
        let Some(kind) = self.create_target(Some(&b.name), None) else { return Vec::new() };
        let (w, name) = (cx.weak_entity(), b.name.clone());
        vec![crate::ui::toast::ToastAction {
            label: format!("Create {}", mr_noun(kind)).into(),
            run: Rc::new(move |window: &mut Window, cx: &mut App| {
                let name = name.clone();
                w.update(cx, |v, cx| v.forge_open_create(name, window, cx)).ok();
            }),
        }]
    }

    pub(super) fn create_on_forge(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(ui) = t.create.as_ref() else { return };
        let (Some(d), Some(c)) = (ui.draft.as_ref(), ui.ctx.as_ref()) else { return };
        let state = create_state(t, ui, d, c);
        let (url, without, more) = new_mr_url(&c.project, &c.source_project, &state.source_branch, d);
        if without {
            cx.write_to_clipboard(ClipboardItem::new_string(d.description.clone()));
            crate::ui::toast::show(
                format!(
                    "The description is too long for the link: it's on the clipboard to paste on {}{}",
                    forge_name(c.project.kind),
                    if more { "; the labels or title were trimmed too" } else { "" }
                ),
                cx,
            );
        }
        self.forge_open_url(url);
    }

    pub(super) fn create_choose_template(&mut self, tab: u32, path: String, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let Some(ui) = t.create.as_mut() else { return };
        let (Some(d), Some(c)) = (ui.draft.clone(), ui.ctx.clone()) else { return };
        let (next, edited) = with_template(&d, &c, c.templates.iter().find(|t| t.path == path));
        // The description would go: said in place, and it's the next choice that replaces it.
        if edited && ui.template_arm.as_deref() != Some(path.as_str()) {
            ui.template_arm = Some(path);
            crate::ui::toast::show(
                "Your edits to the description are replaced by the template: choose it again to replace them",
                cx,
            );
            cx.notify();
            return;
        }
        ui.template_arm = None;
        if let Some(f) = ui.description.clone() {
            let text = next.description.clone();
            f.update(cx, |f, cx| f.set_text(&text, cx));
        }
        self.create_update(tab, cx, move |d| *d = next);
    }

    pub(super) fn create_escape(&mut self, tab: u32, cx: &mut Context<Self>) {
        self.forge_close_create(tab, cx);
    }
}

//! Merge requests: the lists (and their ETag-less fallback), an MR's detail and label colours,
//! merging, auto-merge, rebases, edits, the create, labels and templates.

use super::{GitLabProvider, KeptLabels, LABELS_REFRESH, json, unreadable};
use crate::http::{Method, encode_component};
use crate::time::{parse_rfc3339, unix_now};
use gitvolt_core::error::{ErrorDetail, GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;

pub const LABELS_PER_PAGE: u32 = 50;

// --- merge requests (reads) ---
pub const MR_PER_PAGE: u32 = 100;
/// The badges' open list reads at most this many pages.
pub const OPEN_PAGES: usize = 5;

impl GitLabProvider {
    pub(super) fn open_mrs_targeting<'a>(
        &'a self,
        project: &'a ForgeProject,
        branch: &'a str,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(async move {
            let path = format!(
                "/projects/{}/merge_requests?state=opened&target_branch={}&per_page=100&with_labels_details=true",
                project.id,
                encode_component(branch)
            );
            let r = self.http.get(&path).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            Ok(Self::fresh(self.mrs_of(project, &list, &HashMap::new()).await, &r))
        })
    }

    pub(super) fn mr_for_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        source: &'a SourceRef,
    ) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Box::pin(async move {
            let path = format!(
                "/projects/{}/merge_requests?source_branch={}&state=all&order_by=updated_at&sort=desc&per_page=20&with_labels_details=true",
                project.id,
                encode_component(&source.branch)
            );
            let r = self.http.get(&path).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            let mrs: Vec<ForgeMr> = self
                .mrs_of(project, &list, &HashMap::new())
                .await
                .into_iter()
                .filter(|m| m.source_project == source.project)
                .collect();
            Ok(Self::fresh(json::pick_for_branch(mrs), &r))
        })
    }

    pub(super) fn set_subscribed<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        on: bool,
    ) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let url = format!("{}/{}", Self::mr_url(project, number), if on { "subscribe" } else { "unsubscribe" });
            // Already so: GitLab answers 304.
            match self.http.send_json(Method::Post, &url, &json!({})).await {
                Ok(r) => Ok(r.json::<Value>(&self.host)?["subscribed"].as_bool().unwrap_or(on)),
                Err(e) if e.message.contains("HTTP 304") => Ok(on),
                Err(e) => Err(e),
            }
        })
    }

    /// The method is the project's (GitLab merges with it); `opts.method` is ignored.
    pub(super) fn merge<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        opts: &'a MergeOptions,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let body = merge_body(opts, false);
            let r = self
                .http
                .send_json(Method::Put, &format!("{}/merge", Self::mr_url(project, number)), &Value::Object(body))
                .await
                .map_err(|e| merge_refused(number, e))?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }

    // --- auto-merge ---
    /// The merge PUT with the auto-merge flags: GitLab merges at once when the pipeline has
    /// passed already (the answer is then merged).
    pub(super) fn set_auto_merge<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        opts: &'a MergeOptions,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let body = merge_body(opts, true);
            let r = self
                .http
                .send_json(Method::Put, &format!("{}/merge", Self::mr_url(project, number)), &Value::Object(body))
                .await
                .map_err(|e| auto_merge_refused(number, e))?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }

    /// `cancel_merge_when_pipeline_succeeds`: still the endpoint's name for GitLab's auto-merge.
    pub(super) fn cancel_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let url = format!("{}/cancel_merge_when_pipeline_succeeds", Self::mr_url(project, number));
            let r = self.http.send_json(Method::Post, &url, &json!({})).await.map_err(|e| cancel_refused(number, e))?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }
    // --- end auto-merge ---

    // --- branch update ---
    /// GitLab's rebase of the source branch onto the target
    /// (https://docs.gitlab.com/api/merge_requests/#rebase-a-merge-request): `PUT …/rebase` answers
    /// 202 once queued, 403 when the user can't push to the source branch (or it's protected from
    /// force pushes, or gone), 409 when GitLab couldn't queue it. `skip_ci` (GitLab 12.6 and
    /// later; an older one ignores it) skips the rebased head's pipeline. It's asynchronous: the
    /// MR, asked `include_rebase_in_progress`, says `rebase_in_progress` until it's done, then
    /// `merge_error` if it failed. GitLab's rebase takes no expected head: `expected_sha` only
    /// tells an old `merge_error` from this rebase's.
    pub(super) fn update_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        how: BranchUpdate,
        expected_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let skip_ci = match how {
                BranchUpdate::Rebase => false,
                BranchUpdate::RebaseSkipCi => true,
                BranchUpdate::Merge => {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        "GitLab updates a source branch by rebasing it",
                    ));
                }
            };
            let url = Self::mr_url(project, number);
            let body = if skip_ci { json!({ "skip_ci": true }) } else { json!({}) };
            self.http
                .send_json(Method::Put, &format!("{url}/rebase"), &body)
                .await
                .map_err(|e| rebase_refused(number, e))?;
            let mut v = Value::Null;
            for ms in crate::time::BRANCH_UPDATE_POLLS_MS {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                // Each look asks GitLab: not an answer the client kept a moment ago.
                self.http.expire_fresh();
                v = self.http.get(&format!("{url}?include_rebase_in_progress=true")).await?.json(&self.host)?;
                if v["rebase_in_progress"].as_bool() != Some(true) {
                    break;
                }
            }
            if let Some(e) = rebase_failed(number, &v, expected_sha) {
                return Err(e);
            }
            self.mr_from(project, &v).await
        })
    }
    // --- end branch update ---

    /// A draft keeps its prefix: a new title for it is sent as `Draft: <title>`.
    pub(super) fn edit<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        edit: &'a MrEdit,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let people = [&edit.reviewers, &edit.assignees].iter().any(|c| c.as_ref().is_some_and(|c| !c.is_empty()));
            if people {
                // The whole lists are sent: from the MR as it is now, not as a GET moments ago saw it.
                self.http.expire_fresh();
            }
            let current = self.current(project, number).await?;
            let draft = current["draft"].as_bool().or(current["work_in_progress"].as_bool()).unwrap_or(false);
            let mut body = json::people_body(&current, edit);
            if let Some(t) = &edit.title {
                let t = json::strip_draft(t.trim());
                body.insert("title".into(), if draft { format!("Draft: {t}") } else { t.to_string() }.into());
            }
            if let Some(d) = &edit.description {
                body.insert("description".into(), d.clone().into());
            }
            if let Some(l) = &edit.labels {
                body.insert("labels".into(), l.join(",").into());
            }
            let sent = |key: &str| body.get(key).and_then(Value::as_array).map_or(0, Vec::len);
            let sent = [sent("reviewer_ids"), sent("assignee_ids")];
            let r = self.http.send_json(Method::Put, &Self::mr_url(project, number), &Value::Object(body)).await?;
            let v: Value = r.json(&self.host)?;
            for ((field, role, change), sent) in
                [("reviewers", "a reviewer", &edit.reviewers), ("assignees", "an assignee", &edit.assignees)]
                    .into_iter()
                    .zip(sent)
            {
                let dropped = json::not_added(&v, field, change.as_ref().map_or(&[][..], |c| &c.add));
                // --- the post-write check: GitLab Free kept only the first. A
                // non-member is dropped the same way: one who is a member was dropped by the limit. ---
                if !dropped.is_empty()
                    && let Some(kept) = json::kept_only(&v, field, sent)
                    && self.http.get(&format!("/projects/{}/members/all/{}", project.id, dropped[0])).await.is_ok()
                {
                    let noun = if field == "reviewers" { "reviewer" } else { "assignee" };
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("GitLab kept only {}: this project allows one {noun}", kept.name),
                    )
                    .with_detail(ErrorDetail::PeopleLimit { role: field.into() }));
                }
                if !dropped.is_empty() {
                    let who = dropped.iter().map(|id| format!("user {id}")).collect::<Vec<_>>().join(", ");
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("GitLab didn't add {who} as {role}: are they a member of {}?", project.path),
                    ));
                }
            }
            self.mr_from(project, &v).await
        })
    }

    /// GitLab's draft is its title's prefix.
    pub(super) fn set_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        draft: bool,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let current = self.current(project, number).await?;
            let title = json::strip_draft(current["title"].as_str().unwrap_or_default()).to_string();
            let title = if draft { format!("Draft: {title}") } else { title };
            let r =
                self.http.send_json(Method::Put, &Self::mr_url(project, number), &json!({ "title": title })).await?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }

    // --- create, people, labels, templates ---
    pub(super) fn create_mr<'a>(
        &'a self,
        project: &'a ForgeProject,
        req: &'a CreateMr,
    ) -> ForgeFuture<'a, CreateOutcome> {
        Box::pin(async move {
            // GitLab creates in the source project; a fork's MR names its target.
            let source_id = if req.source.project == project.path {
                project.id
            } else {
                self.project(&req.source.project).await?.value.id
            };
            let body = json::create_body(req, source_id, project.id);
            let r = self.http.send_json(Method::Post, &format!("/projects/{source_id}/merge_requests"), &body).await?;
            let mr = json::created_mr(&r.json(&self.host)?, &req.source.project, &project.path)
                .ok_or_else(|| unreadable(&self.host, "merge request"))?;
            Ok(CreateOutcome { mr, failed: Vec::new() })
        })
    }

    pub(super) fn labels<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeLabel>> {
        Box::pin(async move {
            let path = format!(
                "/projects/{}/labels?search={}&per_page={LABELS_PER_PAGE}",
                project.id,
                encode_component(query.trim())
            );
            let r = self.http.get(&path).await?;
            Ok(r.json::<Vec<Value>>(&self.host)?.iter().filter_map(json::label).collect())
        })
    }

    pub(super) fn mr_templates<'a>(
        &'a self,
        project: &'a ForgeProject,
        branch: &'a str,
    ) -> ForgeFuture<'a, Vec<MrTemplate>> {
        Box::pin(async move {
            use gitvolt_core::forge::create::{
                GITLAB_TEMPLATE_DIR, MAX_TEMPLATES, clip_template, is_template_path, sort_templates, template_name,
            };
            let at = encode_component(branch);
            let tree = format!(
                "/projects/{}/repository/tree?path={}&ref={at}&per_page=100",
                project.id,
                encode_component(GITLAB_TEMPLATE_DIR)
            );
            let entries: Vec<Value> = match self.http.get(&tree).await {
                Ok(r) => r.json(&self.host)?,
                // No such directory on that branch: no templates (a final answer).
                Err(e) if e.kind == GbErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            let paths: Vec<String> = entries
                .iter()
                .filter(|e| e["type"] == "blob")
                .filter_map(|e| e["path"].as_str())
                .filter(|p| is_template_path(ForgeKind::GitLab, p))
                .take(MAX_TEMPLATES)
                .map(str::to_string)
                .collect();
            let mut out = Vec::with_capacity(paths.len());
            for path in paths {
                // One file the token can't read (or that went away) is skipped, not the whole list.
                let r = match self
                    .http
                    .get(&format!("/projects/{}/repository/files/{}/raw?ref={at}", project.id, encode_component(&path)))
                    .await
                {
                    Ok(r) => r,
                    Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => continue,
                    Err(e) => return Err(e),
                };
                out.push(MrTemplate { name: template_name(&path), body: clip_template(&r.body), path });
            }
            Ok(sort_templates(out))
        })
    }

    // --- stacks ---
    /// Points the MR at `target_branch`: `PUT …/merge_requests/:iid`.
    pub(super) fn retarget<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        target_branch: &'a str,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let r = self
                .http
                .send_json(
                    Method::Put,
                    &Self::mr_url(project, number),
                    &serde_json::json!({ "target_branch": target_branch }),
                )
                .await?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }
}

impl GitLabProvider {
    /// A project's path by id (cached).
    async fn project_path(&self, project: &ForgeProject, id: u64) -> Result<String, GbError> {
        if id == project.id {
            return Ok(project.path.clone());
        }
        let cached = self.paths.lock().expect("paths poisoned").get(&id).cloned();
        if let Some(p) = cached {
            return Ok(p);
        }
        // A project the token can't see (a private fork: 404 or 403) is cached too, so each id is
        // asked once; a network error or a rate limit isn't, and fails the call as before.
        let looked_up = match self.http.get(&Self::project_url(&id.to_string())).await {
            Ok(r) => {
                r.json::<Value>(&self.host).ok().and_then(|v| v["path_with_namespace"].as_str().map(str::to_string))
            }
            Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => None,
            Err(e) => return Err(e),
        };
        let path = looked_up.unwrap_or_else(|| format!("project {id}"));
        self.paths.lock().expect("paths poisoned").insert(id, path.clone());
        Ok(path)
    }

    /// An MR's source project path; one the token can't see (a private fork) is named by id.
    async fn source_of(&self, project: &ForgeProject, v: &Value) -> String {
        match v["source_project_id"].as_u64() {
            Some(id) => self.project_path(project, id).await.unwrap_or_else(|_| format!("project {id}")),
            None => project.path.clone(),
        }
    }

    /// The open MRs for `filter`, newest activity first; `with_pipelines`: with their heads'
    /// pipelines (the list), else without (the badges).
    pub(super) async fn list_open(
        &self,
        project: &ForgeProject,
        filter: MrFilter,
        with_pipelines: bool,
    ) -> Result<Fresh<Vec<ForgeMr>>, GbError> {
        let mut path = format!(
            "/projects/{}/merge_requests?state=opened&order_by=updated_at&sort=desc&per_page={MR_PER_PAGE}&with_labels_details=true",
            project.id
        );
        match filter {
            MrFilter::All => {}
            MrFilter::Mine => path.push_str("&scope=created_by_me"),
            MrFilter::ReviewRequested => path.push_str(&format!("&reviewer_id={}", self.me().await?.id)),
        }
        // The badges (no pipelines) read every page, so an MR past the first hundred still badges.
        let (list, fresh) = self.open_list(project, &path, if with_pipelines { 1 } else { OPEN_PAGES }).await?;
        let mut pipelines = HashMap::new();
        if with_pipelines {
            self.refresh_pipelines(project, &list).await;
            for sha in list.iter().filter_map(|v| v["sha"].as_str()) {
                if let Some(p) = self.pipelines.get(project.id, sha) {
                    pipelines.insert(sha.to_string(), p);
                }
            }
        }
        let mrs = self.mrs_of(project, &list, &pipelines).await;
        Ok(fresh.map(|()| mrs))
    }

    /// The MRs at `path`, following up to `pages` pages. Conditional when GitLab sends ETags;
    /// when it doesn't, the kept body answers unless `changed_since` says an MR changed.
    async fn open_list(
        &self,
        project: &ForgeProject,
        path: &str,
        pages: usize,
    ) -> Result<(Vec<Value>, Fresh<()>), GbError> {
        let kept = self
            .unconditional
            .lock()
            .expect("lists poisoned")
            .get(path)
            .cloned()
            .filter(|(_, _, all)| *all || pages == 1);
        if let Some((mut body, mark, _)) = kept
            && !self.changed_since(project, mark).await?
        {
            body.truncate(pages.saturating_mul(MR_PER_PAGE as usize));
            return Ok((
                body,
                Fresh { value: (), not_modified: true, poll_interval_secs: None, fetched_at: unix_now() },
            ));
        }
        let r = self.http.get(path).await?;
        let mut list: Vec<Value> = r.json(&self.host)?;
        let mut next = r.next_page.clone();
        for _ in 1..pages {
            let Some(p) = next.take() else { break };
            let more = self.http.get(&p).await?;
            list.extend(more.json::<Vec<Value>>(&self.host)?);
            next = more.next_page.clone();
        }
        let all = next.is_none();
        self.note_mark(project.id, &list);
        let mark = self.marks.lock().expect("marks poisoned").get(&project.id).copied();
        let mut lists = self.unconditional.lock().expect("lists poisoned");
        match mark.filter(|_| !r.etag) {
            Some(m) => {
                lists.insert(path.to_string(), (list.clone(), m, all));
                // Just read: as good as a probe that found nothing since (the poll's other list).
                self.unchanged.lock().expect("probes poisoned").insert((project.id, m), self.http.fresh_mark());
            }
            None => {
                lists.remove(path);
            }
        }
        Ok((list, Self::fresh((), &r)))
    }

    /// Keeps the newest `updated_at` among `list` as the project's mark.
    fn note_mark(&self, project: u64, list: &[Value]) {
        let newest = list.iter().filter_map(|v| v["updated_at"].as_str().and_then(parse_rfc3339)).max();
        if let Some(n) = newest {
            let mut marks = self.marks.lock().expect("marks poisoned");
            let m = marks.entry(project).or_insert(n);
            *m = (*m).max(n);
        }
    }

    /// Whether any of the project's MRs (any state, any filter) changed after `mark`: one MR at
    /// most, so the answer is small. A merged, closed, edited or new MR moves its `updated_at`.
    async fn changed_since(&self, project: &ForgeProject, mark: i64) -> Result<bool, GbError> {
        let seen = self.unchanged.lock().expect("probes poisoned").get(&(project.id, mark)).copied();
        if seen.is_some_and(|m| self.http.still_fresh(m)) {
            return Ok(false);
        }
        // `updated_after` includes its own second.
        let after = crate::time::format_rfc3339(mark + 1);
        let r = self
            .http
            .get(&format!(
                "/projects/{}/merge_requests?state=all&order_by=updated_at&sort=desc&per_page=1&updated_after={}",
                project.id,
                encode_component(&after)
            ))
            .await?;
        let found: Vec<Value> = r.json(&self.host)?;
        self.note_mark(project.id, &found);
        let mut unchanged = self.unchanged.lock().expect("probes poisoned");
        unchanged.retain(|(p, _), m| *p != project.id || self.http.still_fresh(*m));
        if found.is_empty() {
            unchanged.insert((project.id, mark), self.http.fresh_mark());
        }
        Ok(!found.is_empty())
    }

    async fn mrs_of(
        &self,
        project: &ForgeProject,
        list: &[Value],
        pipelines: &HashMap<String, ForgePipeline>,
    ) -> Vec<ForgeMr> {
        let mut out = Vec::with_capacity(list.len());
        for v in list {
            let source = self.source_of(project, v).await;
            if let Some(mut m) = json::mr(v, &project.path, &source) {
                if m.pipeline.is_none() {
                    m.pipeline = m.head_sha.as_ref().and_then(|s| pipelines.get(s).cloned());
                }
                out.push(m);
            }
        }
        self.names.learn_mrs(&out);
        out
    }

    /// Colours for `mr`'s labels that came without one (a single MR's GET): from the project's
    /// labels (its groups' included), kept per project and asked again (an ETag-revalidated GET)
    /// only when the MR names a label that was neither there nor missing at the last ask, or
    /// after `LABELS_REFRESH`. `ask` false (a hover card): only what's kept. Best effort: a
    /// failure leaves plain chips.
    async fn fill_label_colors(&self, project: &ForgeProject, mr: &mut ForgeMr, ask: bool) {
        let wanted: Vec<String> = mr.labels.iter().filter(|l| !mr.label_colors.contains_key(*l)).cloned().collect();
        if wanted.is_empty() {
            return;
        }
        let kept = self.label_colors.lock().expect("label colours poisoned").get(&project.id).cloned();
        let known = |k: &KeptLabels| {
            k.at.elapsed() < LABELS_REFRESH && wanted.iter().all(|l| k.colors.contains_key(l) || k.missing.contains(l))
        };
        let colors = match kept {
            Some(k) if !ask || known(&k) => k.colors,
            None if !ask => return,
            kept => match self
                .http
                .get(&format!("/projects/{}/labels?per_page=100", project.id))
                .await
                .and_then(|r| r.json::<Vec<Value>>(&self.host))
            {
                Ok(list) => {
                    let colors: HashMap<String, String> = list
                        .iter()
                        .filter_map(json::label)
                        .filter_map(|l| Some((l.name, label_color(l.color.as_deref()?)?)))
                        .collect();
                    let missing = wanted.iter().filter(|l| !colors.contains_key(*l)).cloned().collect();
                    self.label_colors.lock().expect("label colours poisoned").insert(
                        project.id,
                        KeptLabels { colors: colors.clone(), missing, at: std::time::Instant::now() },
                    );
                    colors
                }
                Err(e) => {
                    tracing::debug!("label colours from {}: {}", self.host, e.message);
                    kept.map(|k| k.colors).unwrap_or_default()
                }
            },
        };
        for l in wanted {
            if let Some(c) = colors.get(&l) {
                mr.label_colors.insert(l, c.clone());
            }
        }
    }

    /// An MR's detail; `card` (a hover card): label colours only as kept.
    pub(super) async fn detail(
        &self,
        project: &ForgeProject,
        number: u64,
        card: bool,
    ) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let url = Self::mr_url(project, number);
        let r = self.http.get(&Self::detail_url(project, number)).await?;
        let v: Value = r.json(&self.host)?;
        let source = self.source_of(project, &v).await;
        // Every tier has `/approvals`; a 404 (an old GitLab) is "no approvals".
        let (approvals, approvals_same) = match self.http.get(&format!("{url}/approvals")).await {
            Ok(a) => (Some(a.json::<Value>(&self.host)?), a.not_modified),
            Err(e) if e.kind == GbErrorKind::NotFound => (None, false),
            Err(e) => return Err(e),
        };
        let mut d = json::detail(&v, &project.path, &source, approvals.as_ref())
            .ok_or_else(|| unreadable(&self.host, "merge request"))?;
        // --- branch update: a fork's branch is pushed to by its author (asked only then) ---
        let fork = v["source_project_id"].as_u64() != v["target_project_id"].as_u64();
        let me = if fork { self.me().await.ok().map(|u| u.id) } else { None };
        d.update = json::update_offer(&v, me);
        // A single MR's GET has label names only (`with_labels_details` is for the lists).
        self.fill_label_colors(project, &mut d.mr, !card).await;
        self.names.learn_detail(&d);
        // Not modified only when the MR and its approvals both were (a 304 each).
        let mut fresh = Self::fresh(d, &r);
        fresh.not_modified &= approvals_same;
        Ok(fresh)
    }

    pub(super) fn mr_url(project: &ForgeProject, number: u64) -> String {
        format!("/projects/{}/merge_requests/{number}", project.id)
    }

    // --- branch update: how far behind its target, and whether GitLab is rebasing it ---
    /// The MR as the detail reads it, and the review session too (one copy, one ETag: the
    /// session's refresh in the same poll answers from it).
    pub(super) fn detail_url(project: &ForgeProject, number: u64) -> String {
        format!("{}?include_diverged_commits_count=true&include_rebase_in_progress=true", Self::mr_url(project, number))
    }

    /// An MR JSON the forge answered a write with, normalized.
    async fn mr_from(&self, project: &ForgeProject, v: &Value) -> Result<ForgeMr, GbError> {
        let source = self.source_of(project, v).await;
        json::mr(v, &project.path, &source).ok_or_else(|| unreadable(&self.host, "merge request"))
    }

    async fn current(&self, project: &ForgeProject, number: u64) -> Result<Value, GbError> {
        self.http.get(&Self::mr_url(project, number)).await?.json(&self.host)
    }
}

// --- merge requests (writes) ---
/// GitLab's refusals of a merge, said plainly: another head sha (409), or it can't merge now
/// (405/406: not open, not approved, a draft, conflicts…).
pub fn merge_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("SHA does not match") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("!{number} changed since it was loaded: refresh and try again"),
        );
    }
    if e.message.contains("HTTP 405") || e.message.contains("HTTP 406") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("GitLab can't merge !{number} now: refresh to see why"),
        );
    }
    e
}

// --- auto-merge ---
/// The merge PUT's body: the options (the messages are GitLab's own) and, for `auto`, both
/// auto-merge flags: `auto_merge` (GitLab 17.11+) and `merge_when_pipeline_succeeds` (before;
/// deprecated since, still read). Each version ignores the one it doesn't know.
pub fn merge_body(opts: &MergeOptions, auto: bool) -> serde_json::Map<String, Value> {
    let mut body = serde_json::Map::new();
    if let Some(s) = opts.squash {
        body.insert("squash".into(), s.into());
    }
    if let Some(d) = opts.delete_source_branch {
        body.insert("should_remove_source_branch".into(), d.into());
    }
    if let Some(sha) = &opts.expected_sha {
        body.insert("sha".into(), sha.clone().into());
    }
    if auto {
        body.insert("auto_merge".into(), true.into());
        body.insert("merge_when_pipeline_succeeds".into(), true.into());
    }
    body
}

/// GitLab's refusals of an auto-merge, said plainly (as `merge_refused`'s).
pub fn auto_merge_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("HTTP 405") || e.message.contains("HTTP 406") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("GitLab can't set !{number} to auto-merge now: refresh to see why"),
        );
    }
    merge_refused(number, e)
}

/// A cancel of an auto-merge that isn't set (any more: it merged, or someone cancelled it).
pub fn cancel_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("HTTP 405") || e.message.contains("HTTP 406") {
        return GbError::new(GbErrorKind::InvalidInput, format!("!{number} isn't set to auto-merge any more: refresh"));
    }
    e
}
// --- end auto-merge ---

// --- branch update ---
/// GitLab's refusals of a rebase (its docs, below), said plainly and never as a token problem:
/// a 403 is about the branch, not the token, so the account stays fine.
pub fn rebase_refused(number: u64, e: GbError) -> GbError {
    if crate::http::is_forbidden(&e) {
        let said = e.message.split_once(crate::http::REFUSED).map_or("", |(_, s)| s);
        let said = said.trim_start_matches("403 Forbidden").trim_start_matches([' ', '-']);
        let said = if said.is_empty() { "the token's user can't push to its source branch" } else { said };
        return GbError::new(GbErrorKind::InvalidInput, format!("GitLab can't rebase !{number}: {said}"));
    }
    if e.message.contains("HTTP 409") || (e.kind == GbErrorKind::InvalidInput && e.message.contains("enqueue")) {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("GitLab couldn't start rebasing !{number}: try again in a moment"),
        );
    }
    e
}

/// The rebase failed: GitLab's `merge_error`, once it's no longer in progress, while the head is
/// still the one it started from (`expected_sha`, when known: an older `merge_error` stays set
/// after a later rebase or push moved the head).
pub fn rebase_failed(number: u64, v: &Value, expected_sha: Option<&str>) -> Option<GbError> {
    if v["rebase_in_progress"].as_bool() == Some(true) {
        return None;
    }
    let said = v["merge_error"].as_str().map(str::trim).filter(|m| !m.is_empty())?;
    if expected_sha.is_some_and(|sha| v["sha"].as_str() != Some(sha)) {
        return None;
    }
    let said: String = gitvolt_core::redact::redact(said).chars().take(200).collect();
    Some(GbError::new(GbErrorKind::InvalidInput, format!("GitLab couldn't rebase !{number}: {said}")))
}
// --- end branch update ---

//! Pull requests: the lists, a PR's detail and scheduled auto-merge, merging, branch updates,
//! edits, the create and its follow-up calls, labels and templates.

use super::reviews::COMMENT_PAGES;
use super::{ForgejoProvider, PER_PAGE, json, unreadable};
use crate::github::GitHubProvider;
use crate::http::{Method, encode_component};
use crate::time::unix_now;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;

pub const OPEN_PAGES: usize = 5;

pub const LABEL_PAGES: usize = 3;
pub const TIMELINE_PAGES: usize = 3;
/// The open PRs whose statuses one list read asks for (one request each).
pub const PIPELINE_LOOKUPS: usize = 20;

impl ForgejoProvider {
    /// Forgejo's list has no head filter: its open PR from the open list, else its most recently
    /// updated closed one.
    pub(super) fn mr_for_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        source: &'a SourceRef,
    ) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Box::pin(async move {
            let ours = |m: &ForgeMr| m.source_branch == source.branch && m.source_project == source.project;
            let open = self.list_open(project, MrFilter::All, false).await?;
            if let Some(m) = open.value.iter().find(|m| ours(m)).cloned() {
                return Ok(open.map(|_| Some(m)));
            }
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self.http.get(&format!("{repo}/pulls?state=closed&sort=recentupdate&limit={PER_PAGE}")).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            Ok(Self::fresh(
                crate::github::json::pick_for_branch(list.iter().filter_map(json::pr).filter(|m| ours(m)).collect()),
                &r,
            ))
        })
    }

    pub(super) fn mr_detail<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
    ) -> ForgeFuture<'a, Fresh<ForgeMrDetail>> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self.http.get(&format!("{repo}/pulls/{number}")).await?;
            let v: Value = r.json(&self.host)?;
            let reviews =
                self.http.get_pages(&format!("{repo}/pulls/{number}/reviews?limit={PER_PAGE}"), COMMENT_PAGES).await?;
            let mut mr = json::pr(&v).ok_or_else(|| unreadable(&self.host, "pull request"))?;
            if let Some(sha) = mr.head_sha.clone() {
                mr.pipeline = self.status_soft(project, &sha).await?.0.map(|p| p.brief());
            }
            mr.review = json::review(&reviews, &v["requested_reviewers"]);
            mr.auto_merge = self.auto_merge(project, &mr).await;
            let fork = v["head"]["repo"]["full_name"] != v["base"]["repo"]["full_name"];
            let me = if fork { self.me_soft().await } else { None };
            let subscribed = match self.http.get(&format!("{repo}/issues/{number}/subscriptions/check")).await {
                Ok(s) => s.json::<Value>(&self.host).ok().and_then(|w| w["subscribed"].as_bool()),
                Err(_) => None,
            };
            let merged_sha = if mr.state == MrState::Merged { json::text_of(&v["merge_commit_sha"]) } else { None };
            let detail = ForgeMrDetail {
                description: v["body"].as_str().unwrap_or_default().to_string(),
                reviewers: mr.review.reviews.iter().map(|x| x.user.clone()).collect(),
                assignees: json::users(&v["assignees"]),
                merge_status: json::merge_status(&v),
                squash: None,
                delete_source_branch: None,
                // Forgejo says the merge base the diff is from.
                base_sha: json::text_of(&v["merge_base"]).or_else(|| json::text_of(&v["base"]["sha"])),
                subscribed,
                body_html: None,
                update: json::update_offer(&v, me),
                merged_sha,
                mr,
            };
            self.names.learn_detail(&detail);
            Ok(Fresh::new(detail, unix_now()))
        })
    }

    /// `PUT` / `DELETE /issues/{n}/subscriptions/{login}`.
    pub(super) fn set_subscribed<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        on: bool,
    ) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let me = self.me().await?;
            let path = format!(
                "{}/issues/{number}/subscriptions/{}",
                GitHubProvider::repo_url(&project.path)?,
                encode_component(&me.username)
            );
            if on {
                self.http.send_json(Method::Put, &path, &json!({})).await?;
            } else {
                self.http.delete(&path).await?;
            }
            Ok(on)
        })
    }

    /// Branch deletion as asked, else as the repository's "delete the branch after merging" says:
    /// Forgejo's API applies that setting only when the merge asks for it (it's the web form's
    /// default), so it's sent explicitly.
    pub(super) fn merge<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        opts: &'a MergeOptions,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let opts = self.deleting_as_set(project, opts).await?;
            self.http
                .send_json(Method::Post, &format!("{repo}/pulls/{number}/merge"), &json::merge_body(&opts, false))
                .await
                .map_err(|e| merge_refused(number, e))?;
            self.pull(project, number).await
        })
    }

    /// The merge with `merge_when_checks_succeed`: Forgejo merges at once when they have.
    pub(super) fn set_auto_merge<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        opts: &'a MergeOptions,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let opts = self.deleting_as_set(project, opts).await?;
            self.http
                .send_json(Method::Post, &format!("{repo}/pulls/{number}/merge"), &json::merge_body(&opts, true))
                .await
                .map_err(|e| merge_refused(number, e))?;
            self.pull(project, number).await
        })
    }

    pub(super) fn cancel_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            self.http.delete(&format!("{}/pulls/{number}/merge", GitHubProvider::repo_url(&project.path)?)).await?;
            self.pull(project, number).await
        })
    }

    /// `POST /pulls/{n}/update?style=merge|rebase`, which Forgejo does before it answers. It
    /// takes no expected head: the head is checked just before.
    pub(super) fn update_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        how: BranchUpdate,
        expected_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let style = match how {
                BranchUpdate::Merge => "merge",
                BranchUpdate::Rebase => "rebase",
                BranchUpdate::RebaseSkipCi => {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        "Forgejo can't rebase without running the checks",
                    ));
                }
            };
            if let Some(sha) = expected_sha {
                self.http.expire_fresh();
                let now = self.pull_json(project, number).await?;
                if !now["head"]["sha"].as_str().is_some_and(|h| h.eq_ignore_ascii_case(sha)) {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("#{number} changed since it was loaded: refresh and try again"),
                    ));
                }
            }
            let path = format!("{}/pulls/{number}/update?style={style}", GitHubProvider::repo_url(&project.path)?);
            self.http.send_json(Method::Post, &path, &json!({})).await?;
            self.pull(project, number).await
        })
    }

    pub(super) fn edit<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        edit: &'a MrEdit,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            if let Some(change) = edit.reviewers.as_ref().filter(|c| !c.is_empty()) {
                self.change_reviewers(project, number, change).await?;
            }
            if let Some(change) = edit.assignees.as_ref().filter(|c| !c.is_empty()) {
                self.change_assignees(project, number, change).await?;
            }
            if let Some(labels) = &edit.labels {
                self.set_labels(project, number, labels, Method::Put).await?;
            }
            let mut body = serde_json::Map::new();
            if let Some(t) = &edit.title {
                body.insert("title".into(), t.trim().into());
            }
            if let Some(d) = &edit.description {
                body.insert("body".into(), d.clone().into());
            }
            if !body.is_empty() {
                self.http
                    .send_json(
                        Method::Patch,
                        &format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?),
                        &Value::Object(body),
                    )
                    .await?;
            }
            self.pull(project, number).await
        })
    }

    /// A draft is a `WIP:` title to Forgejo: the title gets it, or loses it.
    pub(super) fn set_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        draft: bool,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            self.http.expire_fresh();
            let v = self.pull_json(project, number).await?;
            let title = v["title"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let next = json::drafted(title, draft);
            if next != title {
                self.http
                    .send_json(
                        Method::Patch,
                        &format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?),
                        &json!({ "title": next }),
                    )
                    .await?;
            }
            self.pull(project, number).await
        })
    }

    pub(super) fn create_mr<'a>(
        &'a self,
        project: &'a ForgeProject,
        req: &'a CreateMr,
    ) -> ForgeFuture<'a, CreateOutcome> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self
                .http
                .send_json(Method::Post, &format!("{repo}/pulls"), &json::create_body(&project.path, req))
                .await?;
            let mut mr = json::pr(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let failed = self
                .follow_up(project, mr.number, req, &[CreatePart::Reviewers, CreatePart::Assignees, CreatePart::Labels])
                .await;
            if !failed.iter().any(|f| f.part == CreatePart::Labels) {
                mr.labels = req.labels.clone();
            }
            Ok(CreateOutcome { mr, failed })
        })
    }

    pub(super) fn labels<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeLabel>> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let q = query.trim().to_lowercase();
            let all = self.http.get_pages(&format!("{repo}/labels?limit={PER_PAGE}"), LABEL_PAGES).await?;
            Ok(all.iter().filter_map(json::label).filter(|l| l.name.to_lowercase().contains(&q)).collect())
        })
    }

    /// The first of Forgejo's template candidates the branch has (`FORGEJO_TEMPLATES`): the
    /// root's listing, then those of the candidate directories it has.
    pub(super) fn mr_templates<'a>(
        &'a self,
        project: &'a ForgeProject,
        branch: &'a str,
    ) -> ForgeFuture<'a, Vec<MrTemplate>> {
        Box::pin(async move {
            use gitvolt_core::forge::create::{FORGEJO_TEMPLATES, clip_template, template_name};
            let repo = &GitHubProvider::repo_url(&project.path)?;
            let at = &encode_component(branch);
            let list = |dir: String| async move {
                let path = if dir.is_empty() {
                    format!("{repo}/contents?ref={at}")
                } else {
                    format!("{repo}/contents/{}?ref={at}", encode_component(&dir))
                };
                match self.http.get(&path).await {
                    Ok(r) => r.json::<Vec<Value>>(&self.host),
                    Err(e) if e.kind == GbErrorKind::NotFound => Ok(Vec::new()),
                    Err(e) => Err(e),
                }
            };
            let root = list(String::new()).await?;
            let mut found: Vec<String> = root
                .iter()
                .filter(|e| e["type"] == "file")
                .filter_map(|e| e["path"].as_str().map(str::to_string))
                .collect();
            for dir in [".forgejo", ".gitea", ".github"] {
                if root.iter().any(|e| e["type"] == "dir" && e["name"] == dir) {
                    found.extend(
                        list(dir.to_string())
                            .await?
                            .iter()
                            .filter(|e| e["type"] == "file")
                            .filter_map(|e| e["path"].as_str().map(str::to_string)),
                    );
                }
            }
            let Some(path) = FORGEJO_TEMPLATES.iter().find(|c| found.iter().any(|f| f == *c)) else {
                return Ok(Vec::new());
            };
            let v: Value = self
                .http
                .get(&format!(
                    "{repo}/contents/{}?ref={at}",
                    path.split('/').map(encode_component).collect::<Vec<_>>().join("/")
                ))
                .await?
                .json(&self.host)?;
            let Some(bytes) = crate::github::json::try_decode_content(&v) else { return Ok(Vec::new()) };
            Ok(vec![MrTemplate { name: template_name(path), body: clip_template(&bytes), path: path.to_string() }])
        })
    }

    /// Points the PR at `target_branch`: `PATCH …/pulls/{n}` with `base`.
    pub(super) fn retarget<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        target_branch: &'a str,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let path = format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?);
            let r = self.http.send_json(Method::Patch, &path, &json!({ "base": target_branch })).await?;
            json::pr(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))
        })
    }
}

impl ForgejoProvider {
    pub(super) async fn pull_json(&self, project: &ForgeProject, number: u64) -> Result<Value, GbError> {
        self.http.get(&format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?)).await?.json(&self.host)
    }

    /// The PR as it is now (after a write), with its scheduled auto-merge.
    async fn pull(&self, project: &ForgeProject, number: u64) -> Result<ForgeMr, GbError> {
        self.http.expire_fresh();
        let mut mr =
            json::pr(&self.pull_json(project, number).await?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
        mr.auto_merge = self.auto_merge(project, &mr).await;
        Ok(mr)
    }

    /// An open PR's scheduled auto-merge, from its timeline (the PR itself doesn't say). Best effort.
    async fn auto_merge(&self, project: &ForgeProject, mr: &ForgeMr) -> Option<AutoMerge> {
        if !matches!(mr.state, MrState::Open | MrState::Draft) {
            return None;
        }
        let repo = GitHubProvider::repo_url(&project.path).ok()?;
        let page = |p: u64| format!("{repo}/issues/{}/timeline?limit={PER_PAGE}&page={p}", mr.number);
        let first = self.http.get(&page(1)).await.ok()?;
        let last = first.last_page.as_deref().and_then(json::page_number).unwrap_or(1);
        // The newest schedule or cancel decides: from the last page back, `TIMELINE_PAGES` at most.
        for p in (2..=last).rev().take(TIMELINE_PAGES) {
            let events: Vec<Value> = self.http.get(&page(p)).await.ok()?.json(&self.host).ok()?;
            if let Some(state) = json::merge_schedule(&events) {
                return state;
            }
        }
        json::merge_schedule(&first.json::<Vec<Value>>(&self.host).ok()?).flatten()
    }

    /// The open PRs for `filter`, newest activity first; `with_checks`: the first page, with the
    /// first PIPELINE_LOOKUPS PRs' statuses (the list), else every page without (the badges).
    pub(super) async fn list_open(
        &self,
        project: &ForgeProject,
        filter: MrFilter,
        with_checks: bool,
    ) -> Result<Fresh<Vec<ForgeMr>>, GbError> {
        let repo = GitHubProvider::repo_url(&project.path)?;
        let r = self.http.get(&format!("{repo}/pulls?state=open&sort=recentupdate&limit={PER_PAGE}")).await?;
        let mut list: Vec<Value> = r.json(&self.host)?;
        if !with_checks {
            let mut next = r.next_page.clone();
            for _ in 1..OPEN_PAGES {
                let Some(p) = next.take() else { break };
                let more = self.http.get(&p).await?;
                list.extend(more.json::<Vec<Value>>(&self.host)?);
                next = more.next_page.clone();
            }
        }
        let me = match filter {
            MrFilter::All => None,
            _ => Some(self.me().await?.username),
        };
        let listed = |v: &Value, me: &str| {
            v["requested_reviewers"].as_array().is_some_and(|a| a.iter().any(|u| u["login"].as_str() == Some(me)))
        };
        let keep = |v: &Value| match (filter, me.as_deref()) {
            (MrFilter::Mine, Some(me)) => v["user"]["login"].as_str() == Some(me),
            (MrFilter::ReviewRequested, Some(me)) => listed(v, me),
            _ => true,
        };
        let mut mrs: Vec<ForgeMr> = Vec::new();
        for v in list.iter().filter(|v| keep(v)) {
            let Some(mut mr) = json::pr(v) else { continue };
            // Forgejo lists an approver as requested too: the reviews of each PR that lists me say
            // whether I'm still asked (usually a handful).
            if let (MrFilter::ReviewRequested, Some(me)) = (filter, me.as_deref()) {
                match self
                    .http
                    .get_pages(&format!("{repo}/pulls/{}/reviews?limit={PER_PAGE}", mr.number), COMMENT_PAGES)
                    .await
                {
                    Ok(reviews) => {
                        mr.review = json::review(&reviews, &v["requested_reviewers"]);
                        if !mr
                            .review
                            .reviews
                            .iter()
                            .any(|x| x.user.username == me && (x.state == ReviewState::Pending || x.requested))
                        {
                            continue;
                        }
                    }
                    Err(e) if e.kind == GbErrorKind::RateLimited => return Err(e),
                    Err(e) => tracing::debug!("reviews of #{}: {}", mr.number, e.message),
                }
            }
            mrs.push(mr);
        }
        if with_checks {
            let now = unix_now();
            let heads: Vec<(String, i64)> = mrs
                .iter()
                .filter_map(|m| Some((m.head_sha.clone()?, m.updated_at)))
                .filter(|(s, at)| self.checks.needs(project.id, [(s.as_str(), *at)], now))
                .take(PIPELINE_LOOKUPS)
                .collect();
            for (sha, stamp) in heads {
                match self.status_soft(project, &sha).await {
                    Ok((p, _)) => self.checks.put(project.id, &sha, p, stamp, now, self.http.fresh_mark()),
                    Err(e) if e.kind == GbErrorKind::RateLimited => break,
                    Err(e) => tracing::debug!("statuses of {sha}: {}", e.message),
                }
            }
            for m in &mut mrs {
                m.pipeline = m.head_sha.as_deref().and_then(|sha| self.checks.get(project.id, sha));
            }
        }
        self.names.learn_mrs(&mrs);
        Ok(Self::fresh(mrs, &r))
    }

    async fn label_ids(&self, project: &ForgeProject, names: &[String]) -> Result<Vec<u64>, GbError> {
        let repo = GitHubProvider::repo_url(&project.path)?;
        let all = self.http.get_pages(&format!("{repo}/labels?limit={PER_PAGE}"), LABEL_PAGES).await?;
        json::label_ids(&all, names, &project.path)
    }

    /// The create's follow-up calls in order: reviewers, assignees, labels. A failed one is
    /// recorded and doesn't stop the next; an empty one is skipped.
    pub(super) async fn follow_up(
        &self,
        project: &ForgeProject,
        number: u64,
        req: &CreateMr,
        parts: &[CreatePart],
    ) -> Vec<PartFailure> {
        let mut failed = Vec::new();
        for part in [CreatePart::Reviewers, CreatePart::Assignees, CreatePart::Labels] {
            if !parts.contains(&part) {
                continue;
            }
            let done = match part {
                CreatePart::Reviewers if !req.reviewers.is_empty() => {
                    self.change_reviewers(project, number, &PeopleEdit { add: req.reviewers.clone(), remove: vec![] })
                        .await
                }
                CreatePart::Assignees if !req.assignees.is_empty() => {
                    self.change_assignees(project, number, &PeopleEdit { add: req.assignees.clone(), remove: vec![] })
                        .await
                }
                CreatePart::Labels if !req.labels.is_empty() => {
                    self.set_labels(project, number, &req.labels, Method::Post).await
                }
                _ => Ok(()),
            };
            if let Err(e) = done {
                failed.push(PartFailure {
                    part,
                    message: e.message.strip_prefix(&format!("{}: ", self.host)).unwrap_or(&e.message).to_string(),
                });
            }
        }
        failed
    }

    /// Adds (`Post`) or replaces (`Put`) the PR's labels, by name.
    async fn set_labels(
        &self,
        project: &ForgeProject,
        number: u64,
        names: &[String],
        how: Method,
    ) -> Result<(), GbError> {
        let ids = self.label_ids(project, names).await?;
        let path = format!("{}/issues/{number}/labels", GitHubProvider::repo_url(&project.path)?);
        self.http.send_json(how, &path, &json!({ "labels": ids })).await?;
        Ok(())
    }

    /// `opts` with its branch deletion decided: as asked, else the repository's default
    /// (`default_delete_branch_after_merge`), which Forgejo's merge API doesn't apply by itself.
    async fn deleting_as_set(&self, project: &ForgeProject, opts: &MergeOptions) -> Result<MergeOptions, GbError> {
        let delete = match opts.delete_source_branch {
            Some(d) => d,
            None => self.project_settings(project).await?.delete_source_branch,
        };
        Ok(MergeOptions { delete_source_branch: Some(delete), ..opts.clone() })
    }
}

/// Forgejo's refusals of a merge, said plainly: the head moved, or it can't merge now (405).
pub fn merge_refused(number: u64, e: GbError) -> GbError {
    let lower = e.message.to_ascii_lowercase();
    if lower.contains("out of date") || lower.contains("does not match") || lower.contains("head commit") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("#{number} changed since it was loaded: refresh and try again"),
        );
    }
    if e.message.contains("HTTP 405") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("Forgejo can't merge #{number} now: refresh to see why"),
        );
    }
    e
}

//! Pull requests: the lists, a PR's detail and subscription, merging, auto-merge, branch
//! updates, edits, the create and its follow-up calls, labels and templates.

use super::reviews::COMMENT_PAGES;
use super::{GITHUB_FULL, GitHubProvider, SUBSCRIPTION_QUERY, json, unreadable};
use crate::http::{Method, encode_component};
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;

// --- pull requests (reads) ---
pub const PR_PER_PAGE: u32 = 100;

/// The badges' open list reads at most this many pages.
pub const OPEN_PAGES: usize = 5;

// --- the create's follow-up calls ---

pub const LABEL_PAGES: usize = 3;

impl GitHubProvider {
    pub(super) fn open_mrs_targeting<'a>(
        &'a self,
        project: &'a ForgeProject,
        branch: &'a str,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let r = self
                .http
                .get(&format!("{repo}/pulls?state=open&base={}&per_page=100", encode_component(branch)))
                .await?;
            let list: Vec<Value> = r.json(&self.host)?;
            Ok(Self::fresh(list.iter().filter_map(json::pr).collect(), &r))
        })
    }

    pub(super) fn mr_for_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        source: &'a SourceRef,
    ) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let owner = source.project.split('/').next().unwrap_or_default();
            let head = encode_component(&format!("{owner}:{}", source.branch));
            let r = self
                .http
                .get(&format!("{repo}/pulls?head={head}&state=all&sort=updated&direction=desc&per_page=10"))
                .await?;
            let list: Vec<Value> = r.json(&self.host)?;
            let mrs: Vec<ForgeMr> =
                list.iter().filter_map(json::pr).filter(|m| m.source_project == source.project).collect();
            Ok(Self::fresh(json::pick_for_branch(mrs), &r))
        })
    }

    /// GraphQL's `updateSubscription` on the PR's node.
    pub(super) fn set_subscribed<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        on: bool,
    ) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let state = if on { "SUBSCRIBED" } else { "UNSUBSCRIBED" };
            let query = "mutation($id: ID!, $state: SubscriptionState!) { updateSubscription(input: {subscribableId: $id, state: $state}) { subscribable { viewerSubscription } } }";
            let r = self
                .http
                .send_json(
                    Method::Post,
                    "/graphql",
                    &json!({ "query": query, "variables": { "id": id, "state": state } }),
                )
                .await?;
            let a: Value = r.json(&self.host)?;
            if let Some(message) = a["errors"][0]["message"].as_str() {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {message}")));
            }
            let now =
                json::subscribed(&a["data"]["updateSubscription"]["subscribable"]["viewerSubscription"]).unwrap_or(on);
            let stamp = v["updated_at"].as_str().unwrap_or_default().to_string();
            self.subscriptions
                .lock()
                .expect("subscriptions poisoned")
                .insert((project.path.clone(), number), (stamp, Some(now)));
            Ok(now)
        })
    }

    /// The method is chosen among the repository's; deleting the branch is the repository's own
    /// setting, so `delete_source_branch` and `squash` are ignored.
    pub(super) fn merge<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        opts: &'a MergeOptions,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let body = merge_body(opts)?;
            let repo = Self::repo_url(&project.path)?;
            self.http
                .send_json(Method::Put, &format!("{repo}/pulls/{number}/merge"), &Value::Object(body))
                .await
                .map_err(|e| merge_refused(number, e))?;
            self.pull(project, number).await
        })
    }

    // --- auto-merge ---
    /// GraphQL's `enablePullRequestAutoMerge` (REST has none), with the method and message;
    /// `squash` and `delete_source_branch` are the method's and the repository's, as for a merge.
    pub(super) fn set_auto_merge<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        opts: &'a MergeOptions,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            self.mutate(&enable_auto_merge(id, opts)?, |m| auto_merge_error(number, m)).await?;
            self.pull(project, number).await
        })
    }

    pub(super) fn cancel_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let query = "mutation($id: ID!) { disablePullRequestAutoMerge(input: {pullRequestId: $id}) { pullRequest { number } } }";
            self.mutate(&json!({ "query": query, "variables": { "id": id } }), |m| {
                GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {m}"))
            })
            .await?;
            self.pull(project, number).await
        })
    }
    // --- end auto-merge ---

    // --- branch update ---
    /// GitHub's Update branch, both ways its merge box offers: a merge of the base into the head
    /// (REST `PUT /repos/{owner}/{repo}/pulls/{n}/update-branch` with `expected_head_sha`:
    /// https://docs.github.com/en/rest/pulls/pulls#update-a-pull-request-branch; 202 Accepted,
    /// 403, 422 when the head moved), or a rebase (GraphQL's `updatePullRequestBranch` with
    /// `updateMethod: REBASE`: https://docs.github.com/en/graphql/reference/mutations#updatepullrequestbranch).
    /// GitHub updates it in the background: the PR is asked again until its head moves.
    pub(super) fn update_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        how: BranchUpdate,
        expected_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            // The PR as it is: its node id (the mutation's), and the head to see move.
            let mut pr = if how == BranchUpdate::Merge && expected_sha.is_some() {
                Value::Null
            } else {
                self.pull_json(project, number).await?
            };
            let from = expected_sha.map(str::to_string).or_else(|| json::text(&pr["head"]["sha"]));
            match how {
                BranchUpdate::Merge => {
                    let body = from.as_ref().map_or_else(|| json!({}), |sha| json!({ "expected_head_sha": sha }));
                    self.http
                        .send_json(Method::Put, &format!("{repo}/pulls/{number}/update-branch"), &body)
                        .await
                        .map_err(|e| update_refused(number, e))?;
                }
                BranchUpdate::Rebase => {
                    let id = pr["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
                    self.mutate(&json!({ "query": UPDATE_BRANCH_MUTATION, "variables": { "id": id, "sha": from, "method": "REBASE" } }), |m| update_error(number, m)).await?;
                }
                BranchUpdate::RebaseSkipCi => {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        "GitHub can't rebase without running the checks",
                    ));
                }
            }
            for ms in crate::time::BRANCH_UPDATE_POLLS_MS {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                // Each look asks GitHub: not an answer the client kept a moment ago.
                self.http.expire_fresh();
                pr = self.pull_json(project, number).await?;
                if json::text(&pr["head"]["sha"]) != from {
                    break;
                }
            }
            json::pr(&pr).ok_or_else(|| unreadable(&self.host, "pull request"))
        })
    }
    // --- end branch update ---

    pub(super) fn edit<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        edit: &'a MrEdit,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            if let Some(change) = edit.reviewers.as_ref().filter(|c| !c.is_empty()) {
                self.change_reviewers(project, number, change).await?;
            }
            if let Some(change) = edit.assignees.as_ref().filter(|c| !c.is_empty()) {
                self.change_assignees(project, number, change).await?;
            }
            if let Some(labels) = &edit.labels {
                self.http
                    .send_json(Method::Put, &format!("{repo}/issues/{number}/labels"), &json!({ "labels": labels }))
                    .await?;
            }
            let mut body = serde_json::Map::new();
            if let Some(t) = &edit.title {
                body.insert("title".into(), t.trim().into());
            }
            if let Some(d) = &edit.description {
                body.insert("body".into(), d.clone().into());
            }
            if !body.is_empty() {
                self.http.send_json(Method::Patch, &format!("{repo}/pulls/{number}"), &Value::Object(body)).await?;
            }
            self.pull(project, number).await
        })
    }

    /// REST can't change it: GraphQL's two mutations.
    pub(super) fn set_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        draft: bool,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?.to_string();
            let mutation = if draft { "convertPullRequestToDraft" } else { "markPullRequestReadyForReview" };
            let query = format!(
                "mutation($id: ID!) {{ {mutation}(input: {{pullRequestId: $id}}) {{ pullRequest {{ isDraft }} }} }}"
            );
            let r = self
                .http
                .send_json(Method::Post, "/graphql", &json!({ "query": query, "variables": { "id": id } }))
                .await?;
            if let Some(message) = r.json::<Value>(&self.host)?["errors"][0]["message"].as_str() {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {message}")));
            }
            self.pull(project, number).await
        })
    }

    // --- create (POST /pulls, then the follow-up calls), people, labels, templates ---
    pub(super) fn create_mr<'a>(
        &'a self,
        project: &'a ForgeProject,
        req: &'a CreateMr,
    ) -> ForgeFuture<'a, CreateOutcome> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let r = self
                .http
                .send_json(Method::Post, &format!("{repo}/pulls"), &json::create_body(&project.path, req))
                .await?;
            let mut mr =
                json::created_pull(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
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
            let repo = Self::repo_url(&project.path)?;
            let q = query.trim().to_lowercase();
            let all = self.http.get_pages(&format!("{repo}/labels?per_page=100"), LABEL_PAGES).await?;
            Ok(all.iter().filter_map(json::label).filter(|l| l.name.to_lowercase().contains(&q)).collect())
        })
    }

    pub(super) fn mr_templates<'a>(
        &'a self,
        project: &'a ForgeProject,
        branch: &'a str,
    ) -> ForgeFuture<'a, Vec<MrTemplate>> {
        Box::pin(async move {
            use gitvolt_core::forge::create::{
                GITHUB_DIR, GITHUB_TEMPLATE_DIR, MAX_TEMPLATES, clip_template, is_template_path, sort_templates,
                template_name,
            };
            let repo = Self::repo_url(&project.path)?;
            let at = encode_component(branch);
            let top: Vec<Value> = match self.http.get(&format!("{repo}/contents/{GITHUB_DIR}?ref={at}")).await {
                Ok(r) => r.json(&self.host)?,
                // No `.github` on that branch: no templates (a final answer). A 403 is an error, so
                // the hub falls back to the local copy (a private repo the token can't read).
                Err(e) if e.kind == GbErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            let mut paths: Vec<String> = Vec::new();
            for e in &top {
                let (Some(kind), Some(path)) = (e["type"].as_str(), e["path"].as_str()) else { continue };
                if kind == "file" && is_template_path(ForgeKind::GitHub, path) {
                    paths.push(path.to_string());
                } else if kind == "dir"
                    && e["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(GITHUB_TEMPLATE_DIR))
                {
                    let inner: Vec<Value> =
                        match self.http.get(&format!("{repo}/contents/{}?ref={at}", enc_path(path))).await {
                            Ok(r) => r.json(&self.host)?,
                            Err(e) if skippable(&e) => continue,
                            Err(e) => return Err(e),
                        };
                    paths.extend(
                        inner
                            .iter()
                            .filter(|x| x["type"] == "file")
                            .filter_map(|x| x["path"].as_str())
                            .filter(|p| is_template_path(ForgeKind::GitHub, p))
                            .map(str::to_string),
                    );
                }
            }
            paths.truncate(MAX_TEMPLATES);
            let mut out = Vec::with_capacity(paths.len());
            for path in paths {
                let v: Value = match self.http.get(&format!("{repo}/contents/{}?ref={at}", enc_path(&path))).await {
                    Ok(r) => r.json(&self.host)?,
                    Err(e) if skippable(&e) => continue,
                    Err(e) => return Err(e),
                };
                let Some(bytes) = json::try_decode_content(&v) else { continue };
                out.push(MrTemplate { name: template_name(&path), body: clip_template(&bytes), path });
            }
            Ok(sort_templates(out))
        })
    }

    // --- stacks ---
    /// Points the PR at `target_branch`: `PATCH …/pulls/:n` with `base`.
    pub(super) fn retarget<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        target_branch: &'a str,
    ) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let path = format!("{}/pulls/{number}", Self::repo_url(&project.path)?);
            let r = self.http.send_json(Method::Patch, &path, &serde_json::json!({ "base": target_branch })).await?;
            json::pr(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))
        })
    }
}

impl GitHubProvider {
    /// A PR's detail; `card` (a hover card): its checks from the list's when kept, and its
    /// subscription only as kept (no GraphQL).
    pub(super) async fn detail(
        &self,
        project: &ForgeProject,
        number: u64,
        card: bool,
    ) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let repo = Self::repo_url(&project.path)?;
        let r = self.http.get_as(&format!("{repo}/pulls/{number}"), GITHUB_FULL).await?;
        let v: Value = r.json(&self.host)?;
        // The `full` reviews, as the discussion and the review session read them: one copy, one ETag.
        let (reviews, reviews_same) = self
            .pages_fresh(&format!("{repo}/pulls/{number}/reviews?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL))
            .await?;
        let mut mr = json::pr(&v).ok_or_else(|| unreadable(&self.host, "pull request"))?;
        let mut checks_same = true;
        match mr.head_sha.clone() {
            Some(sha) if card && self.checks.has(project.id, &sha) => mr.pipeline = self.checks.get(project.id, &sha),
            Some(sha) => {
                let (p, same) = self.checks_soft(project, &sha).await?;
                (mr.pipeline, checks_same) = (p.map(|p| p.brief()), same);
            }
            None => {}
        }
        mr.review = json::review(&reviews, &v["requested_reviewers"]);
        let reviewers = mr.review.reviews.iter().map(|x| x.user.clone()).collect();
        // --- branch update: a fork's head is pushed to by its author (who the user is: asked once) ---
        let fork = v["head"]["repo"]["full_name"] != v["base"]["repo"]["full_name"];
        let me = if fork { self.me_soft().await } else { None };
        // An open PR's is its test merge (`refs/pull/<n>/merge`), never on the base.
        let merged_sha = if mr.state == MrState::Merged { json::text(&v["merge_commit_sha"]) } else { None };
        let detail = ForgeMrDetail {
            description: v["body"].as_str().unwrap_or_default().to_string(),
            reviewers,
            assignees: json::users(&v["assignees"]),
            merge_status: json::merge_status(&v),
            squash: None,
            delete_source_branch: None,
            base_sha: json::text(&v["base"]["sha"]),
            subscribed: if card {
                self.kept_subscription(project, number)
            } else {
                self.subscription(project, number, v["updated_at"].as_str().unwrap_or_default()).await
            },
            mr,
            body_html: json::text(&v["body_html"]),
            update: json::update_offer(&v, me),
            merged_sha,
        };
        self.names.learn_detail(&detail);
        // Not modified only when the PR, its reviews and its checks all were (a 304 each).
        let mut fresh = Self::fresh(detail, &r);
        fresh.not_modified &= reviews_same && checks_same;
        Ok(fresh)
    }

    /// The open PRs for `filter`, newest activity first; `with_checks`: the first PIPELINE_LOOKUPS
    /// with their checks (the list), else none (the badges).
    pub(super) async fn list_open(
        &self,
        project: &ForgeProject,
        filter: MrFilter,
        with_checks: bool,
    ) -> Result<Fresh<Vec<ForgeMr>>, GbError> {
        let repo = Self::repo_url(&project.path)?;
        let r = self
            .http
            .get(&format!("{repo}/pulls?state=open&sort=updated&direction=desc&per_page={PR_PER_PAGE}"))
            .await?;
        let mut list: Vec<Value> = r.json(&self.host)?;
        // The badges (no checks) read every page, so a PR past the first hundred still badges.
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
        let keep = |v: &Value| match (filter, me.as_deref()) {
            (MrFilter::Mine, Some(me)) => v["user"]["login"].as_str() == Some(me),
            (MrFilter::ReviewRequested, Some(me)) => {
                v["requested_reviewers"].as_array().is_some_and(|a| a.iter().any(|u| u["login"].as_str() == Some(me)))
            }
            _ => true,
        };
        let mut mrs: Vec<ForgeMr> = list.iter().filter(|v| keep(v)).filter_map(json::pr).collect();
        if with_checks {
            self.refresh_checks(project, &mrs).await;
            for m in &mut mrs {
                m.pipeline = m.head_sha.as_deref().and_then(|sha| self.checks.get(project.id, sha));
            }
        }
        self.names.learn_mrs(&mrs);
        Ok(Self::fresh(mrs, &r))
    }

    // --- notifications ---
    /// The token's user's subscription to PR `number` (GraphQL's `viewerSubscription`), asked
    /// again only once the PR's `stamp` (its `updated_at`) moved. Best effort: `None` if GitHub
    /// didn't say.
    async fn subscription(&self, project: &ForgeProject, number: u64, stamp: &str) -> Option<bool> {
        let key = (project.path.clone(), number);
        if let Some((s, v)) = self.subscriptions.lock().expect("subscriptions poisoned").get(&key)
            && s == stamp
        {
            return *v;
        }
        let (owner, name) = project.path.split_once('/')?;
        let body =
            json!({ "query": SUBSCRIPTION_QUERY, "variables": { "owner": owner, "name": name, "number": number } });
        let v: Value = self.http.send_json(Method::Post, "/graphql", &body).await.ok()?.json(&self.host).ok()?;
        let on = json::subscribed(&v["data"]["repository"]["pullRequest"]["viewerSubscription"]);
        self.subscriptions.lock().expect("subscriptions poisoned").insert(key, (stamp.to_string(), on));
        on
    }

    /// The subscription as last asked, however old: a hover card asks no GraphQL.
    fn kept_subscription(&self, project: &ForgeProject, number: u64) -> Option<bool> {
        self.subscriptions
            .lock()
            .expect("subscriptions poisoned")
            .get(&(project.path.clone(), number))
            .and_then(|(_, v)| *v)
    }

    /// The `full` PR, as the detail reads it: one copy, one ETag (a review session's refresh in
    /// the same poll answers from it).
    pub(super) async fn pull_json(&self, project: &ForgeProject, number: u64) -> Result<Value, GbError> {
        self.http
            .get_as(&format!("{}/pulls/{number}", Self::repo_url(&project.path)?), GITHUB_FULL)
            .await?
            .json(&self.host)
    }

    /// The PR as it is now (after a write).
    async fn pull(&self, project: &ForgeProject, number: u64) -> Result<ForgeMr, GbError> {
        json::pr(&self.pull_json(project, number).await?).ok_or_else(|| unreadable(&self.host, "pull request"))
    }

    /// The requested parts in order: reviewers, assignees, labels. A failed one is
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
            if let Err(e) = self.add_part(project, number, req, part).await {
                failed.push(PartFailure { part, message: part_message(&self.host, &e) });
            }
        }
        failed
    }

    async fn add_part(
        &self,
        project: &ForgeProject,
        number: u64,
        req: &CreateMr,
        part: CreatePart,
    ) -> Result<(), GbError> {
        let repo = Self::repo_url(&project.path)?;
        let (path, body) = match part {
            CreatePart::Reviewers if !req.reviewers.is_empty() => (
                format!("{repo}/pulls/{number}/requested_reviewers"),
                json!({ "reviewers": self.logins(&req.reviewers).await? }),
            ),
            CreatePart::Assignees if !req.assignees.is_empty() => (
                format!("{repo}/issues/{number}/assignees"),
                json!({ "assignees": self.logins(&req.assignees).await? }),
            ),
            CreatePart::Labels if !req.labels.is_empty() => {
                (format!("{repo}/issues/{number}/labels"), json!({ "labels": req.labels }))
            }
            _ => return Ok(()),
        };
        let r = self.http.send_json(Method::Post, &path, &body).await?;
        if part == CreatePart::Assignees {
            let wanted: Vec<String> = body["assignees"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str().map(str::to_string))
                .collect();
            let missing = json::not_assigned(&r.json(&self.host)?, &wanted);
            if !missing.is_empty() {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    format!("couldn't assign: {}", missing.join(", ")),
                ));
            }
        }
        Ok(())
    }
}

// --- pull requests (writes) ---
/// GitHub's refusals of a merge, said plainly: the head moved (409), or it can't merge now (405).
pub fn merge_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("Head branch was modified") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("#{number} changed since it was loaded: refresh and try again"),
        );
    }
    if e.message.contains("HTTP 405") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("GitHub can't merge #{number} now: refresh to see why"),
        );
    }
    e
}

/// GitHub's name for a merge method; `Err` for the ones it doesn't have.
fn method_word(m: MergeMethod) -> Result<&'static str, GbError> {
    match m {
        MergeMethod::Merge => Ok("merge"),
        MergeMethod::Squash => Ok("squash"),
        MergeMethod::Rebase => Ok("rebase"),
        MergeMethod::SemiLinear => {
            Err(GbError::new(GbErrorKind::InvalidInput, "GitHub can't merge with semi-linear merges"))
        }
        MergeMethod::FastForward => {
            Err(GbError::new(GbErrorKind::InvalidInput, "GitHub can't merge with fast-forward merges"))
        }
    }
}

// --- auto-merge ---
/// The merge PUT's body: the method and the expected head (the message is GitHub's own).
pub fn merge_body(opts: &MergeOptions) -> Result<serde_json::Map<String, Value>, GbError> {
    let mut body = serde_json::Map::new();
    body.insert("merge_method".into(), method_word(opts.method.unwrap_or(MergeMethod::Merge))?.into());
    if let Some(sha) = &opts.expected_sha {
        body.insert("sha".into(), sha.clone().into());
    }
    Ok(body)
}

/// GraphQL's `enablePullRequestAutoMerge` for the PR's node `id` (REST has none).
pub fn enable_auto_merge(id: &str, opts: &MergeOptions) -> Result<Value, GbError> {
    let method = method_word(opts.method.unwrap_or(MergeMethod::Merge))?.to_ascii_uppercase();
    let query = "mutation($id: ID!, $method: PullRequestMergeMethod!, $sha: GitObjectID) { enablePullRequestAutoMerge(input: {pullRequestId: $id, mergeMethod: $method, expectedHeadOid: $sha}) { pullRequest { number } } }";
    Ok(json!({ "query": query, "variables": { "id": id, "method": method, "sha": opts.expected_sha } }))
}

/// GitHub's GraphQL refusal of an auto-merge, said plainly.
pub fn auto_merge_error(number: u64, message: &str) -> GbError {
    let plain = if message.contains("Auto merge is not allowed") || message.contains("not allowed for this repository")
    {
        "Auto-merge isn't enabled for this repository".to_string()
    } else if message.contains("Head branch was modified") {
        format!("#{number} changed since it was loaded: refresh and try again")
    } else if message.contains("clean status") {
        format!("#{number} can merge now: use Merge")
    } else {
        format!("GitHub: {message}")
    };
    GbError::new(GbErrorKind::InvalidInput, plain)
}
// --- end auto-merge ---

// --- branch update ---
/// Updates the head with its base (`updateMethod`: `MERGE` or `REBASE`), while it's `sha`.
pub const UPDATE_BRANCH_MUTATION: &str = "mutation($id: ID!, $sha: GitObjectID, $method: PullRequestBranchUpdateMethod) { updatePullRequestBranch(input: {pullRequestId: $id, expectedHeadOid: $sha, updateMethod: $method}) { pullRequest { number } } }";

/// GitHub's REST refusals of an update, said plainly: the head moved (422), or the user can't
/// push to it (403: about the branch, not the token, so the account stays fine).
pub fn update_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("expected head sha") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("#{number} changed since it was loaded: refresh and try again"),
        );
    }
    if crate::http::is_forbidden(&e) {
        let said = e.message.split_once(crate::http::REFUSED).map_or("", |(_, s)| s);
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!(
                "GitHub can't update #{number}'s branch: {}",
                if said.is_empty() { "you can't push to it" } else { said }
            ),
        );
    }
    e
}

/// GitHub's GraphQL refusal of an update, said plainly.
pub fn update_error(number: u64, message: &str) -> GbError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("head branch was modified") || lower.contains("expected head") {
        return GbError::new(
            GbErrorKind::InvalidInput,
            format!("#{number} changed since it was loaded: refresh and try again"),
        );
    }
    GbError::new(GbErrorKind::InvalidInput, format!("GitHub couldn't update #{number}'s branch: {message}"))
}
// --- end branch update ---

/// A template entry GitHub won't show us is skipped; network, rate-limit and 401 errors still fail.
fn skippable(e: &GbError) -> bool {
    e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(e)
}

/// The reason alone, for the toast: "github.com: Validation Failed: …" → "Validation Failed: …".
fn part_message(host: &str, e: &GbError) -> String {
    e.message.strip_prefix(&format!("{host}: ")).unwrap_or(&e.message).to_string()
}

/// A repository path for `/contents/…`: each segment encoded, the `/` kept.
fn enc_path(path: &str) -> String {
    path.split('/').map(encode_component).collect::<Vec<_>>().join("/")
}

//! The discussions and reviews: comments, reactions, review threads, reviews, and the review's
//! drafts (kept here until the review goes, as `LocalDraft`s).

use super::{ForgejoProvider, LocalDraft, PER_PAGE, ThreadAt, json, unreadable};
use crate::github::GitHubProvider;
use crate::http::{Method, encode_component};
use crate::time::unix_now;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;

pub const COMMENT_PAGES: usize = 5;

/// Comments whose reactions one discussions read asks for (the comments carry no summary).
pub const REACTION_LOOKUPS: usize = 10;

impl ForgejoProvider {
    pub(super) fn discussions<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeDiscussion>>> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let comments = self
                .http
                .get_pages(&format!("{repo}/issues/{number}/comments?limit={PER_PAGE}"), COMMENT_PAGES)
                .await?;
            let reviews =
                self.http.get_pages(&format!("{repo}/pulls/{number}/reviews?limit={PER_PAGE}"), COMMENT_PAGES).await?;
            let code = self.code_comments(&repo, number, &reviews).await?;
            let (mut ds, at) = json::discussions(&comments, &reviews, &code);
            self.threads.lock().expect("threads poisoned").insert((project.path.clone(), number), at);
            self.fill_reactions(&repo, &mut ds).await;
            self.names.learn_discussions(&ds);
            Ok(Fresh::new(ds, unix_now()))
        })
    }

    /// A review thread (`thread-<root>`) gets a one-comment review on its line, which Forgejo
    /// shows in that thread; anything else goes to the conversation.
    pub(super) fn reply<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NewNote,
    ) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let Some(root) =
                note.discussion.as_deref().and_then(|d| d.strip_prefix("thread-")).and_then(|r| r.parse::<u64>().ok())
            else {
                let r = self
                    .http
                    .send_json(Method::Post, &format!("{repo}/issues/{number}/comments"), &json!({ "body": note.body }))
                    .await?;
                return json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"));
            };
            let at = self.thread(project, number, root).await?;
            self.refuse_beside_pending(&repo, number).await?;
            let r = self
                .http
                .send_json(
                    Method::Post,
                    &format!("{repo}/pulls/{number}/reviews"),
                    &json::thread_reply_body(&at, &note.body),
                )
                .await?;
            let id = r.json::<Value>(&self.host)?["id"].as_u64().ok_or_else(|| unreadable(&self.host, "review"))?;
            let comments = self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments"), 1).await?;
            comments.first().and_then(json::comment_note).ok_or_else(|| unreadable(&self.host, "review comment"))
        })
    }

    /// The comment's reactions, read first; then the one asked for added or removed, unless it's
    /// so already.
    pub(super) fn react<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        note: &'a NoteRef,
        name: &'a str,
        on: bool,
    ) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Box::pin(async move {
            let url = format!("{}/reactions", comment_url(&GitHubProvider::repo_url(&project.path)?, note)?);
            let me = self.me().await?;
            let mut list = self.http.get_pages(&url, 1).await?;
            let mine = list
                .iter()
                .position(|r| r["content"].as_str() == Some(name) && r["user"]["id"].as_u64() == Some(me.id));
            match (on, mine) {
                (true, None) => {
                    let r = self.http.send_json(Method::Post, &url, &json!({ "content": name })).await?;
                    list.push(r.json(&self.host)?);
                }
                (false, Some(i)) => {
                    self.http.send_json(Method::Delete, &url, &json!({ "content": name })).await?;
                    list.remove(i);
                }
                _ => {}
            }
            Ok(json::reaction_list(&list, Some(me.id)))
        })
    }

    pub(super) fn edit_note<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        note: &'a NoteRef,
        body: &'a str,
    ) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let r = self
                .http
                .send_json(
                    Method::Patch,
                    &comment_url(&GitHubProvider::repo_url(&project.path)?, note)?,
                    &json!({ "body": body }),
                )
                .await?;
            json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"))
        })
    }

    /// A conversation comment only: Forgejo's API answers a code comment's delete without deleting it.
    pub(super) fn delete_note<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        note: &'a NoteRef,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            if !note.discussion.starts_with("issue-") {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    "Forgejo's API can't delete a review comment: delete it on Forgejo",
                ));
            }
            self.http.delete(&comment_url(&GitHubProvider::repo_url(&project.path)?, note)?).await?;
            Ok(())
        })
    }

    pub(super) fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.review(project, number, &ReviewSubmit { event: ReviewEvent::Approve, body: String::new() }).await?;
            Ok(())
        })
    }

    pub(super) fn request_changes<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        body: &'a str,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.review(project, number, &ReviewSubmit { event: ReviewEvent::RequestChanges, body: body.to_string() })
                .await?;
            Ok(())
        })
    }

    /// One review: `POST /pulls/{n}/reviews` with the event and its message.
    pub(super) fn review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, ReviewOutcome> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            self.http
                .send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json::review_body(review))
                .await?;
            Ok(ReviewOutcome::default())
        })
    }

    /// `pulls/comments/{root}/resolve` (or `unresolve`) on the thread's first comment. A Forgejo
    /// without that API answers 404, as for a comment that's gone: both are said.
    pub(super) fn resolve<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        discussion: &'a str,
        resolved: bool,
    ) -> ForgeFuture<'a, ThreadState> {
        Box::pin(async move {
            let root = discussion
                .strip_prefix("thread-")
                .and_then(|r| r.parse::<u64>().ok())
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Only a review thread can be resolved"))?;
            let repo = GitHubProvider::repo_url(&project.path)?;
            let verb = if resolved { "resolve" } else { "unresolve" };
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls/comments/{root}/{verb}"), &json!({})).await.map_err(|e| {
                if e.kind == GbErrorKind::NotFound {
                    GbError::new(GbErrorKind::NotFound, format!("{} didn't {verb} the thread: its comment is gone, or this Forgejo is older than its API for it", self.host))
                } else {
                    e
                }
            })?;
            Ok(json::thread_state(&r.json(&self.host)?))
        })
    }

    // --- review comments ---
    pub(super) fn review_diff<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDiff> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let refs = json::diff_refs(&self.pull_json(project, number).await?)
                .ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let r = self.http.get(&format!("{repo}/pulls/{number}.diff")).await?;
            Ok(ReviewDiff { refs, files: json::review_files(&String::from_utf8_lossy(&r.body)) })
        })
    }

    pub(super) fn review_drafts<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDrafts> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let pending = self.pending_review(&repo, number).await?;
            let mut drafts: Vec<ReviewDraft> = match pending {
                Some((id, _)) => {
                    self.review_comments(&repo, number, id).await?.iter().filter_map(json::draft).collect()
                }
                None => Vec::new(),
            };
            let local: Vec<ReviewDraft> = self
                .drafts
                .lock()
                .expect("drafts poisoned")
                .get(&(project.path.clone(), number))
                .map(|l| l.iter().map(json::local_draft).collect())
                .unwrap_or_default();
            let pending_review =
                pending.map(|(id, _)| id.to_string()).or_else(|| (!local.is_empty()).then(|| "local".to_string()));
            drafts.extend(local);
            let refs = json::diff_refs(&self.pull_json(project, number).await?);
            Ok(ReviewDrafts { refs, drafts, pending_review, can_draft: true })
        })
    }

    /// Kept here until its review goes (`LocalDraft`): no request.
    pub(super) fn add_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let id = self.next_draft.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let d = LocalDraft {
                id,
                anchor: comment.anchor.clone(),
                body: comment.body.clone(),
                head: comment.refs.head_sha.clone(),
            };
            let view = json::local_draft(&d);
            self.drafts.lock().expect("drafts poisoned").entry((project.path.clone(), number)).or_default().push(d);
            Ok(view)
        })
    }

    /// A draft kept here changes here; one of a pending review made on the web is its comment.
    pub(super) fn edit_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        id: &'a str,
        body: &'a str,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            if let Some(n) = id.strip_prefix("local-").and_then(|n| n.parse::<u64>().ok()) {
                let mut drafts = self.drafts.lock().expect("drafts poisoned");
                let d = drafts
                    .get_mut(&(project.path.clone(), number))
                    .and_then(|l| l.iter_mut().find(|d| d.id == n))
                    .ok_or_else(|| GbError::new(GbErrorKind::NotFound, "That draft is gone"))?;
                d.body = body.to_string();
                return Ok(json::local_draft(d));
            }
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self
                .http
                .send_json(
                    Method::Patch,
                    &format!("{repo}/issues/comments/{}", encode_component(id)),
                    &json!({ "body": body }),
                )
                .await?;
            let v: Value = r.json(&self.host)?;
            Ok(ReviewDraft {
                id: id.to_string(),
                body: v["body"].as_str().unwrap_or(body).to_string(),
                position: None,
                reply_to: None,
            })
        })
    }

    /// A draft kept here just goes. One of a pending review made on the web is deleted on the
    /// forge (`DELETE …/reviews/{id}/comments/{comment}`), the review and its other comments kept;
    /// a Forgejo without that API (404 or 405) is said, nothing changed.
    pub(super) fn delete_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        id: &'a str,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            if let Some(n) = id.strip_prefix("local-").and_then(|n| n.parse::<u64>().ok()) {
                if let Some(l) = self.drafts.lock().expect("drafts poisoned").get_mut(&(project.path.clone(), number)) {
                    l.retain(|d| d.id != n);
                }
                return Ok(());
            }
            let repo = GitHubProvider::repo_url(&project.path)?;
            let Some((review, _)) = self.pending_review(&repo, number).await? else { return Ok(()) };
            self.http.delete(&format!("{repo}/pulls/{number}/reviews/{review}/comments/{}", encode_component(id))).await.map_err(|e| {
                if e.kind == GbErrorKind::NotFound || e.message.contains("HTTP 405") {
                    GbError::new(GbErrorKind::NotFound, format!("{} didn't delete the comment: it's gone, or this Forgejo can't delete one comment of a pending review. Discard the review, or delete the comment on the web", self.host))
                } else {
                    e
                }
            })?;
            Ok(())
        })
    }

    /// The review with the event, the message and the drafts written against the PR's head, as
    /// one POST (Forgejo files a pending review made on the web under it too); without such
    /// drafts, that pending review is submitted, or else the composer's review goes. Drafts
    /// written against an older head follow, one comment review per head on its commit: Forgejo
    /// places a review's comments on its one `commit_id`, and their lines are that commit's.
    /// Whatever wasn't sent stays.
    pub(super) fn submit_review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, SubmitOutcome> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let posted = !review.body.trim().is_empty();
            let key = (project.path.clone(), number);
            let local = self.drafts.lock().expect("drafts poisoned").remove(&key).unwrap_or_default();
            let keep = |left: Vec<LocalDraft>| {
                if !left.is_empty() {
                    self.drafts.lock().expect("drafts poisoned").entry(key.clone()).or_default().splice(0..0, left);
                }
            };
            let head = if local.is_empty() {
                None
            } else {
                match self.pull_json(project, number).await {
                    Ok(v) => crate::github::json::text(&v["head"]["sha"]),
                    Err(e) => {
                        keep(local);
                        return Err(e);
                    }
                }
            };
            let (current, older): (Vec<LocalDraft>, Vec<LocalDraft>) =
                local.into_iter().partition(|d| head.as_deref() == Some(d.head.as_str()));
            let comments =
                |ds: &[LocalDraft]| ds.iter().map(|d| json::line_comment(&d.anchor, &d.body)).collect::<Vec<_>>();
            let sent = if !current.is_empty() {
                self.http
                    .send_json(
                        Method::Post,
                        &format!("{repo}/pulls/{number}/reviews"),
                        &json::review_with(review, head.as_deref(), comments(&current)),
                    )
                    .await
                    .map(|_| ())
            } else {
                match self.pending_review(&repo, number).await {
                    Ok(Some((id, _))) => self
                        .http
                        .send_json(
                            Method::Post,
                            &format!("{repo}/pulls/{number}/reviews/{id}"),
                            &json::review_body(review),
                        )
                        .await
                        .map(|_| ()),
                    // Only drafts on older heads, and nothing to say: they're the review.
                    Ok(None) if review.event == ReviewEvent::Comment && !posted && !older.is_empty() => Ok(()),
                    Ok(None) => self.review(project, number, review).await.map(|_| ()),
                    Err(e) => Err(e),
                }
            };
            if let Err(e) = sent {
                keep(current.into_iter().chain(older).collect());
                return Err(e);
            }
            let mut heads: Vec<String> = Vec::new();
            for d in &older {
                if !heads.contains(&d.head) {
                    heads.push(d.head.clone());
                }
            }
            let mut left = older;
            for h in heads {
                let (these, rest): (Vec<LocalDraft>, Vec<LocalDraft>) = left.into_iter().partition(|d| d.head == h);
                let note = ReviewSubmit { event: ReviewEvent::Comment, body: String::new() };
                if let Err(e) = self
                    .http
                    .send_json(
                        Method::Post,
                        &format!("{repo}/pulls/{number}/reviews"),
                        &json::review_with(&note, Some(&h), comments(&these)),
                    )
                    .await
                {
                    let n = these.len() + rest.len();
                    keep(these.into_iter().chain(rest).collect());
                    return Err(GbError::new(
                        e.kind,
                        format!(
                            "Your review went in, but {n} comment{} written against an older commit didn't, and stay pending: {}",
                            if n == 1 { "" } else { "s" },
                            e.message
                        ),
                    ));
                }
                left = rest;
            }
            Ok(SubmitOutcome { body_posted: posted, event_sent: true, ..SubmitOutcome::default() })
        })
    }

    pub(super) fn discard_review<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, u32> {
        Box::pin(async move {
            let local = self
                .drafts
                .lock()
                .expect("drafts poisoned")
                .remove(&(project.path.clone(), number))
                .map_or(0, |l| l.len() as u32);
            let repo = GitHubProvider::repo_url(&project.path)?;
            let Some((id, _)) = self.pending_review(&repo, number).await? else { return Ok(local) };
            let count = self.review_comments(&repo, number, id).await?.len() as u32;
            self.http.delete(&format!("{repo}/pulls/{number}/reviews/{id}")).await?;
            Ok(local + count)
        })
    }

    /// A one-comment review, published at once: its thread.
    pub(super) fn comment_now<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ForgeDiscussion> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            self.refuse_beside_pending(&repo, number).await?;
            let body = json::review_with(
                &ReviewSubmit { event: ReviewEvent::Comment, body: String::new() },
                Some(&comment.refs.head_sha),
                vec![json::line_comment(&comment.anchor, &comment.body)],
            );
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &body).await?;
            let id = r.json::<Value>(&self.host)?["id"].as_u64().ok_or_else(|| unreadable(&self.host, "review"))?;
            let comments = self.review_comments(&repo, number, id).await?;
            let (ds, at) = json::discussions(&[], &[], &comments);
            self.threads
                .lock()
                .expect("threads poisoned")
                .entry((project.path.clone(), number))
                .or_default()
                .extend(at);
            ds.into_iter().next().ok_or_else(|| unreadable(&self.host, "review comment"))
        })
    }
    // --- end review comments ---
}

impl ForgejoProvider {
    /// Who reacted to the comments (their JSON says nothing of it): the first REACTION_LOOKUPS.
    async fn fill_reactions(&self, repo: &str, ds: &mut [ForgeDiscussion]) {
        if !ds.iter().any(|d| !d.id.starts_with("review-")) {
            return;
        }
        let me = self.me().await.ok().map(|u| u.id);
        let mut asked = 0;
        for d in ds.iter_mut().filter(|d| !d.id.starts_with("review-")) {
            for n in d.notes.iter_mut() {
                if asked == REACTION_LOOKUPS {
                    return;
                }
                asked += 1;
                let Ok(list) = self.http.get_pages(&format!("{repo}/issues/comments/{}/reactions", n.id), 1).await
                else {
                    continue;
                };
                n.reactions = json::reaction_list(&list, me);
            }
        }
    }

    /// Every comment of the PR's submitted reviews that has any.
    async fn code_comments(&self, repo: &str, number: u64, reviews: &[Value]) -> Result<Vec<Value>, GbError> {
        let mut out = Vec::new();
        for r in reviews
            .iter()
            .filter(|r| r["comments_count"].as_u64().unwrap_or(0) > 0 && r["state"].as_str() != Some("PENDING"))
        {
            let Some(id) = r["id"].as_u64() else { continue };
            out.extend(self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments"), 1).await?);
        }
        Ok(out)
    }

    // --- review comments ---
    /// The user's pending review on the PR (Forgejo lists only its author's): its id and the
    /// commit it's on.
    async fn pending_review(&self, repo: &str, number: u64) -> Result<Option<(u64, Option<String>)>, GbError> {
        let me = self.me_soft().await;
        let reviews =
            self.http.get_pages(&format!("{repo}/pulls/{number}/reviews?limit={PER_PAGE}"), COMMENT_PAGES).await?;
        Ok(reviews
            .iter()
            .find(|r| r["state"].as_str() == Some("PENDING") && me.is_none_or(|m| r["user"]["id"].as_u64() == Some(m)))
            .and_then(|r| Some((r["id"].as_u64()?, crate::github::json::text(&r["commit_id"])))))
    }

    async fn review_comments(&self, repo: &str, number: u64, review: u64) -> Result<Vec<Value>, GbError> {
        self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{review}/comments"), COMMENT_PAGES).await
    }

    /// A published code comment would take the user's pending review with it (Forgejo files every
    /// code comment of the user's under that review): refused while there's one.
    async fn refuse_beside_pending(&self, repo: &str, number: u64) -> Result<(), GbError> {
        match self.pending_review(repo, number).await? {
            Some(_) => Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!(
                    "On Forgejo this would publish your pending review on #{number} with it: add it to the review, or submit or discard the review first"
                ),
            )),
            None => Ok(()),
        }
    }
    // --- end review comments ---

    /// Where review thread `root` is, from the last discussions read (or read now).
    async fn thread(&self, project: &ForgeProject, number: u64, root: u64) -> Result<ThreadAt, GbError> {
        let key = (project.path.clone(), number);
        let known =
            |s: &Self| s.threads.lock().expect("threads poisoned").get(&key).and_then(|m| m.get(&root)).cloned();
        if let Some(at) = known(self) {
            return Ok(at);
        }
        self.discussions(project, number).await?;
        known(self).ok_or_else(|| {
            GbError::new(GbErrorKind::NotFound, format!("Forgejo has no such review thread on #{number}"))
        })
    }
}

/// A conversation comment's (`issue-…`) or code comment's (`thread-…`) URL: both are issue
/// comments to Forgejo. A review's summary (`review-…`) is neither.
pub fn comment_url(repo: &str, note: &NoteRef) -> Result<String, GbError> {
    if !note.discussion.starts_with("issue-") && !note.discussion.starts_with("thread-") {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            "A review's summary can't be changed here: open it on Forgejo",
        ));
    }
    if note.note.is_empty() || !note.note.bytes().all(|b| b.is_ascii_digit()) {
        return Err(GbError::new(GbErrorKind::InvalidInput, "Forgejo has no such comment"));
    }
    Ok(format!("{repo}/issues/comments/{}", note.note))
}

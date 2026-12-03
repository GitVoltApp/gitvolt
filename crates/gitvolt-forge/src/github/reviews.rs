//! The discussions and reviews: comments, reactions, review threads (resolving), reviews,
//! and the pending review's drafts.

use super::{GITHUB_FULL, GitHubProvider, KeptThreads, THREADS_REFRESH, Threads, json, unreadable};
use crate::http::{Method, encode_component};
use crate::time::unix_now;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;

pub const COMMENT_PAGES: usize = 5;
// --- comment actions ---
/// Comments whose reactions (who, and whether the user's among them) one discussions read asks
/// for, at most; the others keep their counts until a later read.
pub const REACTION_LOOKUPS: usize = 20;
pub const REACTION_PAGES: usize = 3;
/// A PR's review threads: their node ids (to resolve), whether and by whom they're resolved, and
/// their first comment's id (the `thread-<id>` discussions are named after it).
pub const REVIEW_THREADS_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!, $after: String) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { reviewThreads(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { id isResolved resolvedBy { login } comments(first: 1) { nodes { databaseId } } } } } } }";
pub const RESOLVE_THREAD_MUTATION: &str =
    "mutation($id: ID!) { resolveReviewThread(input: {threadId: $id}) { thread { isResolved resolvedBy { login } } } }";
pub const UNRESOLVE_THREAD_MUTATION: &str = "mutation($id: ID!) { unresolveReviewThread(input: {threadId: $id}) { thread { isResolved resolvedBy { login } } } }";
pub const THREAD_PAGES: usize = 3;

// --- review comments ---
/// A review's diff reads at most this many pages of 100 files (GitHub lists 3000 at most).
pub const REVIEW_FILE_PAGES: usize = 30;
pub const ADD_REVIEW_MUTATION: &str = "mutation($pr: ID!, $commit: GitObjectID) { addPullRequestReview(input: {pullRequestId: $pr, commitOID: $commit}) { pullRequestReview { id } } }";
pub const ADD_THREAD_MUTATION: &str = "mutation($review: ID!, $path: String!, $body: String!, $line: Int!, $side: DiffSide!, $startLine: Int, $startSide: DiffSide) { addPullRequestReviewThread(input: {pullRequestReviewId: $review, path: $path, body: $body, line: $line, side: $side, startLine: $startLine, startSide: $startSide}) { thread { id path line startLine diffSide startDiffSide isOutdated comments(first: 1) { nodes { id body } } } } }";
pub const EDIT_DRAFT_MUTATION: &str = "mutation($id: ID!, $body: String!) { updatePullRequestReviewComment(input: {pullRequestReviewCommentId: $id, body: $body}) { pullRequestReviewComment { id body } } }";
pub const DELETE_DRAFT_MUTATION: &str =
    "mutation($id: ID!) { deletePullRequestReviewComment(input: {id: $id}) { clientMutationId } }";
pub const SUBMIT_REVIEW_MUTATION: &str = "mutation($review: ID!, $event: PullRequestReviewEvent!, $body: String) { submitPullRequestReview(input: {pullRequestReviewId: $review, event: $event, body: $body}) { pullRequestReview { id state } } }";
pub const DISCARD_REVIEW_MUTATION: &str =
    "mutation($review: ID!) { deletePullRequestReview(input: {pullRequestReviewId: $review}) { clientMutationId } }";
/// GitHub answered a new thread with none (`thread: null`) and no reason.
pub const THREAD_REFUSED: &str = "GitHub won't take a comment on that line";
pub const SINGLE_WHILE_PENDING: &str =
    "GitHub won't post a single comment while your review is pending: add it to the review, or submit the review first";

/// GitHub refuses a single comment while the user's review is pending: said plainly.
pub(crate) fn single_comment_refused(e: GbError) -> GbError {
    if e.kind == GbErrorKind::InvalidInput && e.message.contains("pending review") {
        return GbError::new(GbErrorKind::InvalidInput, SINGLE_WHILE_PENDING);
    }
    e
}
// --- end review comments ---

/// A conversation comment's (`issue-…`) or review comment's (`thread-…`) URL; a review's summary
/// (`review-…`) is neither.
pub fn comment_url(repo: &str, note: &NoteRef) -> Result<String, GbError> {
    let kind = if note.discussion.starts_with("issue-") {
        "issues"
    } else if note.discussion.starts_with("thread-") {
        "pulls"
    } else {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            "A review's summary can't be changed here: open it on GitHub",
        ));
    };
    if note.note.is_empty() || !note.note.bytes().all(|b| b.is_ascii_digit()) {
        return Err(GbError::new(GbErrorKind::InvalidInput, "GitHub has no such comment"));
    }
    Ok(format!("{repo}/{kind}/comments/{}", note.note))
}
// --- end comment actions ---

/// The names and counts of `reactions`: what a comment's summary says.
fn counts(reactions: &[ForgeReaction]) -> Vec<(String, u32)> {
    reactions.iter().map(|r| (r.name.clone(), r.count)).collect()
}

impl GitHubProvider {
    pub(super) fn discussions<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeDiscussion>>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let (comments, a) = self
                .pages_fresh(&format!("{repo}/issues/{number}/comments?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL))
                .await?;
            let (review_comments, b) = self
                .pages_fresh(&format!("{repo}/pulls/{number}/comments?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL))
                .await?;
            let (reviews, c) = self
                .pages_fresh(&format!("{repo}/pulls/{number}/reviews?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL))
                .await?;
            let mut ds = json::discussions(&comments, &review_comments, &reviews);
            self.fill_reactions(&repo, &mut ds).await;
            self.fill_threads(project, number, &mut ds, a && b && c).await;
            self.names.learn_discussions(&ds);
            Ok(Fresh::new(ds, unix_now()))
        })
    }

    // --- writes ---
    /// A review thread (`thread-<root>`) gets a reply in it; anything else goes to the conversation.
    pub(super) fn reply<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NewNote,
    ) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let path = match note.discussion.as_deref().and_then(|d| d.strip_prefix("thread-")) {
                Some(root) => format!("{repo}/pulls/{number}/comments/{}/replies", encode_component(root)),
                None => format!("{repo}/issues/{number}/comments"),
            };
            let r = self.http.send_json(Method::Post, &path, &json!({ "body": note.body })).await?;
            json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"))
        })
    }

    // --- comment actions ---
    /// The comment's reactions, read first (removing one takes its id); then the one asked for
    /// added or removed, unless it's so already.
    pub(super) fn react<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        note: &'a NoteRef,
        name: &'a str,
        on: bool,
    ) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Box::pin(async move {
            if !GITHUB_REACTIONS.contains(&name) {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub has no :{name}: reaction")));
            }
            let url = format!("{}/reactions", comment_url(&Self::repo_url(&project.path)?, note)?);
            let me = self.me().await?;
            let mut list = self.http.get_pages(&format!("{url}?per_page=100"), REACTION_PAGES).await?;
            let mine = list
                .iter()
                .position(|r| r["content"].as_str() == Some(name) && r["user"]["id"].as_u64() == Some(me.id));
            match (on, mine) {
                (true, None) => {
                    let r = self.http.send_json(Method::Post, &url, &json!({ "content": name })).await?;
                    list.push(r.json(&self.host)?);
                }
                (false, Some(i)) => {
                    let id = list[i]["id"].as_u64().ok_or_else(|| unreadable(&self.host, "reaction"))?;
                    self.http.delete(&format!("{url}/{id}")).await?;
                    list.remove(i);
                }
                _ => {}
            }
            let after = json::reaction_list(&list, Some(me.id));
            self.reaction_lists.lock().expect("reactions poisoned").insert(url, (counts(&after), after.clone()));
            Ok(after)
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
                    &comment_url(&Self::repo_url(&project.path)?, note)?,
                    &json!({ "body": body }),
                )
                .await?;
            json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"))
        })
    }

    pub(super) fn delete_note<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        note: &'a NoteRef,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http.delete(&comment_url(&Self::repo_url(&project.path)?, note)?).await?;
            Ok(())
        })
    }

    /// A review thread (`thread-<first comment id>`) by its node id, from the last read (or read now).
    pub(super) fn resolve<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        discussion: &'a str,
        resolved: bool,
    ) -> ForgeFuture<'a, ThreadState> {
        Box::pin(async move {
            let root = discussion
                .strip_prefix("thread-")
                .and_then(|r| r.parse::<u64>().ok())
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Only a review thread can be resolved"))?;
            let key = (project.path.clone(), number);
            let known = |s: &Self| {
                s.threads
                    .lock()
                    .expect("threads poisoned")
                    .get(&key)
                    .and_then(|k| k.threads.get(&root))
                    .map(|(id, _, _)| id.clone())
            };
            let id = match known(self) {
                Some(id) => id,
                None => {
                    self.review_threads(project, number).await;
                    known(self).ok_or_else(|| {
                        GbError::new(GbErrorKind::NotFound, format!("GitHub has no such review thread on #{number}"))
                    })?
                }
            };
            let (query, field) = if resolved {
                (RESOLVE_THREAD_MUTATION, "resolveReviewThread")
            } else {
                (UNRESOLVE_THREAD_MUTATION, "unresolveReviewThread")
            };
            let v: Value = self
                .http
                .send_json(Method::Post, "/graphql", &json!({ "query": query, "variables": { "id": id } }))
                .await?
                .json(&self.host)?;
            if let Some(m) = v["errors"][0]["message"].as_str() {
                return Err(GbError::other(format!("GitHub: {m}")));
            }
            let t = &v["data"][field]["thread"];
            let now = t["isResolved"].as_bool().ok_or_else(|| unreadable(&self.host, "review thread"))?;
            Ok(ThreadState { resolved: now, resolved_by: json::text(&t["resolvedBy"]["login"]).filter(|_| now) })
        })
    }
    // --- end comment actions ---

    pub(super) fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            self.http
                .send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json!({ "event": "APPROVE" }))
                .await?;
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
            let repo = Self::repo_url(&project.path)?;
            self.http
                .send_json(
                    Method::Post,
                    &format!("{repo}/pulls/{number}/reviews"),
                    &json!({ "event": "REQUEST_CHANGES", "body": body }),
                )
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
            let repo = Self::repo_url(&project.path)?;
            self.http
                .send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json::review_body(review))
                .await?;
            Ok(ReviewOutcome::default())
        })
    }

    // --- review comments ---
    pub(super) fn review_diff<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDiff> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let refs = json::diff_refs(&self.pull_json(project, number).await?)
                .ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let files =
                self.http.get_pages(&format!("{repo}/pulls/{number}/files?per_page=100"), REVIEW_FILE_PAGES).await?;
            Ok(ReviewDiff { refs, files: json::review_files(&files) })
        })
    }

    /// The pending review's comments by REST (GraphQL's review comments have no side).
    pub(super) fn review_drafts<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDrafts> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let pending = self.pending_review(project, number).await?;
            let drafts = match &pending {
                Some((id, _)) => self
                    .http
                    .get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments?per_page=100"), COMMENT_PAGES)
                    .await?
                    .iter()
                    .filter_map(json::draft)
                    .collect(),
                None => Vec::new(),
            };
            let refs = json::diff_refs(&self.pull_json(project, number).await?);
            Ok(ReviewDrafts { refs, drafts, pending_review: pending.map(|(_, node)| node), can_draft: true })
        })
    }

    /// Into the pending review, which a first draft starts on the head it was written against.
    /// A review this call started and whose thread GitHub then refused is taken back: an empty
    /// pending review would stop Comment now.
    pub(super) fn add_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let (review, started) = match self.pending_review(project, number).await? {
                Some((_, node)) => (node, false),
                None => match self.start_review(project, number, &comment.refs.head_sha).await {
                    Ok(node) => (node, true),
                    // Two quick first drafts: the other one started it meanwhile. Into that one.
                    Err(e) if e.message.contains("pending review") => match self.pending_review(project, number).await?
                    {
                        Some((_, node)) => (node, false),
                        None => return Err(e),
                    },
                    Err(e) => return Err(e),
                },
            };
            let thread = self
                .graphql_data(
                    &json!({ "query": ADD_THREAD_MUTATION, "variables": json::thread_variables(comment, &review) }),
                    "addPullRequestReviewThread",
                )
                .await
                .and_then(|v| match json::thread_draft(&v["thread"]) {
                    Some(d) => Ok(d),
                    None if v["thread"].is_null() => Err(GbError::new(GbErrorKind::InvalidInput, THREAD_REFUSED)),
                    None => Err(unreadable(&self.host, "review thread")),
                });
            if thread.is_err() && started {
                let taken = self
                    .graphql_data(
                        &json!({ "query": DISCARD_REVIEW_MUTATION, "variables": { "review": review } }),
                        "deletePullRequestReview",
                    )
                    .await;
                if let Err(e) = taken {
                    tracing::warn!("couldn't take back the empty pending review on {}: {}", self.host, e.message);
                }
            }
            thread
        })
    }

    pub(super) fn edit_draft<'a>(
        &'a self,
        _project: &'a ForgeProject,
        _number: u64,
        id: &'a str,
        body: &'a str,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let v = self
                .graphql_data(
                    &json!({ "query": EDIT_DRAFT_MUTATION, "variables": { "id": id, "body": body } }),
                    "updatePullRequestReviewComment",
                )
                .await?;
            let c = &v["pullRequestReviewComment"];
            Ok(ReviewDraft {
                id: json::text(&c["id"]).unwrap_or_else(|| id.to_string()),
                body: c["body"].as_str().unwrap_or(body).to_string(),
                position: None,
                reply_to: None,
            })
        })
    }

    pub(super) fn delete_draft<'a>(
        &'a self,
        _project: &'a ForgeProject,
        _number: u64,
        id: &'a str,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.graphql_data(
                &json!({ "query": DELETE_DRAFT_MUTATION, "variables": { "id": id } }),
                "deletePullRequestReviewComment",
            )
            .await?;
            Ok(())
        })
    }

    /// The pending review with the event and its summary; without one, the composer's review.
    pub(super) fn submit_review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, SubmitOutcome> {
        Box::pin(async move {
            let Some((_, node)) = self.pending_review(project, number).await? else {
                self.review(project, number, review).await?;
                return Ok(SubmitOutcome {
                    body_posted: !review.body.trim().is_empty(),
                    event_sent: true,
                    ..SubmitOutcome::default()
                });
            };
            let body = (!review.body.trim().is_empty()).then(|| review.body.clone());
            self.graphql_data(&json!({ "query": SUBMIT_REVIEW_MUTATION, "variables": { "review": node, "event": json::event_word(review.event), "body": body } }), "submitPullRequestReview").await?;
            Ok(SubmitOutcome { body_posted: body.is_some(), event_sent: true, ..SubmitOutcome::default() })
        })
    }

    pub(super) fn discard_review<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, u32> {
        Box::pin(async move {
            let Some((id, node)) = self.pending_review(project, number).await? else { return Ok(0) };
            let repo = Self::repo_url(&project.path)?;
            let count = self
                .http
                .get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments?per_page=100"), COMMENT_PAGES)
                .await?
                .len() as u32;
            self.graphql_data(
                &json!({ "query": DISCARD_REVIEW_MUTATION, "variables": { "review": node } }),
                "deletePullRequestReview",
            )
            .await?;
            Ok(count)
        })
    }

    pub(super) fn comment_now<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ForgeDiscussion> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let r = self
                .http
                .send_json(Method::Post, &format!("{repo}/pulls/{number}/comments"), &json::comment_body(comment))
                .await
                .map_err(single_comment_refused)?;
            let v: Value = r.json(&self.host)?;
            json::discussions(&[], std::slice::from_ref(&v), &[])
                .into_iter()
                .next()
                .ok_or_else(|| unreadable(&self.host, "review comment"))
        })
    }
    // --- end review comments ---
}

impl GitHubProvider {
    // --- comment actions ---
    /// Who reacted and whether the user did, for the comments with reactions (their summaries
    /// say only how many): kept per comment and asked again only when its counts change, at most
    /// REACTION_LOOKUPS a read. The user is asked once, and only when some comment has any.
    async fn fill_reactions(&self, repo: &str, ds: &mut [ForgeDiscussion]) {
        let mut asked = 0;
        let mut me: Option<Option<u64>> = None;
        for d in ds.iter_mut() {
            for n in d.notes.iter_mut().filter(|n| !n.reactions.is_empty()) {
                let Ok(url) = comment_url(repo, &NoteRef { discussion: d.id.clone(), note: n.id.clone() })
                    .map(|u| format!("{u}/reactions"))
                else {
                    continue;
                };
                let now = counts(&n.reactions);
                let kept = self
                    .reaction_lists
                    .lock()
                    .expect("reactions poisoned")
                    .get(&url)
                    .filter(|(c, _)| *c == now)
                    .map(|(_, l)| l.clone());
                if let Some(l) = kept {
                    n.reactions = l;
                    continue;
                }
                if asked == REACTION_LOOKUPS {
                    continue;
                }
                asked += 1;
                if me.is_none() {
                    me = Some(self.me().await.ok().map(|u| u.id));
                }
                let Ok(list) = self.http.get_pages(&format!("{url}?per_page=100"), REACTION_PAGES).await else {
                    continue;
                };
                let l = json::reaction_list(&list, me.flatten());
                self.reaction_lists.lock().expect("reactions poisoned").insert(url, (counts(&l), l.clone()));
                n.reactions = l;
            }
        }
    }

    /// The PR's review threads, one GraphQL query (a page per 100 threads): each thread's first
    /// comment id → (node id, resolved, by whom). The node ids are kept for Resolve. `None`:
    /// GitHub didn't answer.
    async fn review_threads(&self, project: &ForgeProject, number: u64) -> Option<Threads> {
        let (owner, name) = project.path.split_once('/')?;
        let writes = self.http.writes();
        let mut out = HashMap::new();
        let mut after: Option<String> = None;
        for _ in 0..THREAD_PAGES {
            let body = json!({ "query": REVIEW_THREADS_QUERY, "variables": { "owner": owner, "name": name, "number": number, "after": after } });
            let v: Value = self.http.send_json(Method::Post, "/graphql", &body).await.ok()?.json(&self.host).ok()?;
            let (page, next) = json::review_threads(&v)?;
            out.extend(page.into_iter().map(|(root, id, resolved, by)| (root, (id, resolved, by))));
            match next {
                Some(c) => after = Some(c),
                None => break,
            }
        }
        self.threads.lock().expect("threads poisoned").insert(
            (project.path.clone(), number),
            KeptThreads { threads: out.clone(), at: std::time::Instant::now(), writes },
        );
        Some(out)
    }

    /// The PR's review threads as last asked, while they still stand: its comments and reviews
    /// all came back unchanged (`rest_same`), no write since, and asked less than
    /// `THREADS_REFRESH` ago (what REST can't see: a thread resolved on GitHub).
    fn threads_kept(&self, project: &ForgeProject, number: u64, rest_same: bool) -> Option<Threads> {
        let kept = self.threads.lock().expect("threads poisoned");
        let k = kept.get(&(project.path.clone(), number))?;
        (rest_same && k.writes == self.http.writes() && k.at.elapsed() < THREADS_REFRESH).then(|| k.threads.clone())
    }

    /// Marks the review threads resolvable, resolved and by whom (`review_threads`, or what's kept
    /// while it stands: `threads_kept`), when the PR has any.
    async fn fill_threads(&self, project: &ForgeProject, number: u64, ds: &mut [ForgeDiscussion], rest_same: bool) {
        if !ds.iter().any(|d| d.id.starts_with("thread-")) {
            return;
        }
        let threads = match self.threads_kept(project, number, rest_same) {
            Some(t) => t,
            None => match self.review_threads(project, number).await {
                Some(t) => t,
                None => return,
            },
        };
        for d in ds.iter_mut() {
            let Some((_, resolved, by)) =
                d.id.strip_prefix("thread-").and_then(|r| r.parse::<u64>().ok()).and_then(|r| threads.get(&r))
            else {
                continue;
            };
            d.resolvable = true;
            d.resolved = *resolved;
            d.resolved_by = by.clone().filter(|_| *resolved);
        }
    }
    // --- end comment actions ---
}

// --- review comments ---

impl GitHubProvider {
    /// The user's pending review on PR `number`: its id and node id.
    async fn pending_review(&self, project: &ForgeProject, number: u64) -> Result<Option<(u64, String)>, GbError> {
        let repo = Self::repo_url(&project.path)?;
        let me = self.me().await?;
        let reviews = self
            .http
            .get_pages_as(&format!("{repo}/pulls/{number}/reviews?per_page=100"), COMMENT_PAGES, GITHUB_FULL)
            .await?;
        Ok(json::pending_review(&reviews, me.id))
    }

    /// A new pending review on PR `number`, on `head`: its node id.
    async fn start_review(&self, project: &ForgeProject, number: u64, head: &str) -> Result<String, GbError> {
        let pr = self.pull_json(project, number).await?;
        let id = json::text(&pr["node_id"]).ok_or_else(|| unreadable(&self.host, "pull request"))?;
        let v = self
            .graphql_data(
                &json!({ "query": ADD_REVIEW_MUTATION, "variables": { "pr": id, "commit": head } }),
                "addPullRequestReview",
            )
            .await?;
        json::text(&v["pullRequestReview"]["id"]).ok_or_else(|| unreadable(&self.host, "review"))
    }
}

// --- end review comments ---

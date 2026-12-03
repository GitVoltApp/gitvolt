//! The discussions and reviews: notes, award emoji, resolving, approvals, request changes,
//! and the review's draft notes.

use super::{AWARDS_REFRESH, GitLabProvider, KeptAwards, json, unreadable};
use crate::http::{Method, encode_component};
use crate::time::unix_now;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;

pub const DISCUSSION_PAGES: usize = 5;
pub const DIFF_PAGES: usize = 3;

// --- review comments ---
/// A review's diff reads at most this many pages of 100 files; its drafts this many of 100.
pub const REVIEW_DIFF_PAGES: usize = 10;
pub const DRAFT_PAGES: usize = 5;

/// GitLab answers a comment it won't take with a 400 naming the note's fields. One about the
/// position (`position`, `line_code`, a line) is said as a refusal of the line; any other in
/// neutral words. Both in GitLab's words, made plain where they're a validation hash.
pub(super) fn line_refused(e: GbError) -> GbError {
    if e.kind == GbErrorKind::Other && e.message.contains("HTTP 400") {
        let said = e.message.split_once(": ").map_or("", |(_, m)| m);
        let lower = said.to_lowercase();
        let about_line = ["position", "line_code", "line code", "line"].iter().any(|w| lower.contains(w));
        let said = plain_validation(said).unwrap_or_else(|| said.to_string());
        let sep = if said.is_empty() { "" } else { ": " };
        let what = if about_line { "GitLab won't take a comment on that line" } else { "GitLab refused the comment" };
        return GbError::new(GbErrorKind::InvalidInput, format!("{what}{sep}{said}"));
    }
    e
}

/// GitLab's validation errors as Ruby prints them (`Note {:line_code=>["can't be blank"],
/// :position=>["is incomplete"]}`, or Ruby 3.4's `{line_code: [...]}`) in plain words: "line
/// code can't be blank; position is incomplete". `None` when `said` isn't one.
fn plain_validation(said: &str) -> Option<String> {
    let inner = said.get(said.find('{')? + 1..said.rfind('}')?)?;
    let mut rest = inner.trim();
    let mut parts = Vec::new();
    while !rest.is_empty() {
        // A key: `:name=>`, `name:`, or `"name"=>` / `"name":`.
        let r = rest.trim_start_matches(':').trim_start_matches('"');
        let end = r.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
        let (key, after) = r.split_at(end);
        let after = after.trim_start_matches('"').trim_start();
        let after = after.strip_prefix("=>").or_else(|| after.strip_prefix(':'))?.trim_start();
        // Its messages: `["a", "b"]`.
        let mut list = after.strip_prefix('[')?;
        let mut said = Vec::new();
        loop {
            list = list.trim_start().trim_start_matches(',').trim_start();
            if let Some(r) = list.strip_prefix(']') {
                list = r;
                break;
            }
            let body = list.strip_prefix('"')?;
            let close = body.find('"')?;
            said.push(&body[..close]);
            list = &body[close + 1..];
        }
        if key.is_empty() || said.is_empty() {
            return None;
        }
        parts.push(format!("{} {}", key.replace('_', " "), said.join(", ")));
        rest = list.trim_start().trim_start_matches(',').trim_start();
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}
// --- end review comments ---

// --- comment actions ---
/// Every note's award emoji, a page of notes at a time (`Note.awardEmoji`: GitLab 16.0 and later).
pub const NOTE_AWARDS_QUERY: &str = "query($path: ID!, $iid: String!, $after: String) { project(fullPath: $path) { mergeRequest(iid: $iid) { notes(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { id awardEmoji { nodes { name user { id username name } } } } } } } }";
pub const AWARD_PAGES: usize = 3;
// --- end comment actions ---

/// Sets the token's user's reviewer state to requested changes (GitLab 17.x; older servers
/// don't know the mutation).
pub const REQUEST_CHANGES_MUTATION: &str = "mutation($path: ID!, $iid: String!) { mergeRequestRequestChanges(input: {projectPath: $path, iid: $iid}) { errors } }";

impl GitLabProvider {
    pub(super) fn discussions<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeDiscussion>>> {
        Box::pin(async move {
            let url = Self::mr_url(project, number);
            // Every page, and whether each was a 304 (what `fill_awards` keeps by).
            let (mut raw, mut same) = (Vec::new(), true);
            let mut next = Some(format!("{url}/discussions?per_page=100"));
            for _ in 0..DISCUSSION_PAGES {
                let Some(p) = next.take() else { break };
                let r = self.http.get(&p).await?;
                same &= r.not_modified;
                raw.extend(r.json::<Vec<Value>>(&self.host)?);
                next = r.next_page;
            }
            let mut ds: Vec<ForgeDiscussion> = raw.iter().filter_map(json::discussion).collect();
            if ds.iter().any(|d| d.notes.iter().any(|n| n.position.is_some())) {
                // The snippets come from the MR's own diffs: best effort (no `/diffs` before GitLab 15.7).
                let diffs =
                    self.http.get_pages(&format!("{url}/diffs?per_page=100"), DIFF_PAGES).await.unwrap_or_default();
                json::fill_snippets(&mut ds, &diffs);
            }
            self.fill_awards(project, number, &mut ds, same).await;
            self.names.learn_discussions(&ds);
            Ok(Fresh::new(ds, unix_now()))
        })
    }

    // --- writes ---
    pub(super) fn reply<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NewNote,
    ) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let url = Self::mr_url(project, number);
            let path = match &note.discussion {
                Some(d) => format!("{url}/discussions/{}/notes", encode_component(d)),
                None => format!("{url}/notes"),
            };
            let r = self.http.send_json(Method::Post, &path, &json!({ "body": note.body })).await?;
            json::note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "note"))
        })
    }

    pub(super) fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http
                .send_json(Method::Post, &format!("{}/approve", Self::mr_url(project, number)), &json!({}))
                .await?;
            Ok(())
        })
    }

    /// Request changes is `request_changes` (the comment, the approval withdrawn), then the
    /// reviewer state set to requested changes (GraphQL's `mergeRequestRequestChanges`); a
    /// server without it (or one that refuses it) leaves it at that: the outcome says so.
    /// Comment and Approve are the default's.
    pub(super) fn review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, ReviewOutcome> {
        Box::pin(async move {
            if review.event != ReviewEvent::RequestChanges {
                return review_by_parts(self, project, number, review).await;
            }
            let mut out = SubmitOutcome::default();
            self.request_changes_steps(project, number, &review.body, true, &mut out).await?;
            Ok(ReviewOutcome { fallback: out.fallback })
        })
    }

    // --- comment actions ---
    /// The note's award emoji, read first (GitLab refuses a second of the same, and removing
    /// one takes its id); then the one asked for added or removed, unless it's so already.
    pub(super) fn react<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NoteRef,
        name: &'a str,
        on: bool,
    ) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Box::pin(async move {
            let url = format!("{}/award_emoji", Self::note_url(project, number, note)?);
            let me = self.me().await?;
            let mut list = self.http.get_pages(&format!("{url}?per_page=100"), AWARD_PAGES).await?;
            let mine =
                list.iter().position(|a| a["name"].as_str() == Some(name) && a["user"]["id"].as_u64() == Some(me.id));
            match (on, mine) {
                (true, None) => {
                    let r = self.http.send_json(Method::Post, &url, &json!({ "name": name })).await?;
                    list.push(r.json(&self.host)?);
                }
                (false, Some(i)) => {
                    let id = list[i]["id"].as_u64().ok_or_else(|| unreadable(&self.host, "reaction"))?;
                    self.http.delete(&format!("{url}/{id}")).await?;
                    list.remove(i);
                }
                _ => {}
            }
            Ok(json::awards(&list, Some(me.id)))
        })
    }

    pub(super) fn edit_note<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NoteRef,
        body: &'a str,
    ) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let r = self
                .http
                .send_json(Method::Put, &Self::note_url(project, number, note)?, &json!({ "body": body }))
                .await?;
            json::note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "note"))
        })
    }

    pub(super) fn delete_note<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NoteRef,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http.delete(&Self::note_url(project, number, note)?).await?;
            Ok(())
        })
    }

    pub(super) fn resolve<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        discussion: &'a str,
        resolved: bool,
    ) -> ForgeFuture<'a, ThreadState> {
        Box::pin(async move {
            let url = format!(
                "{}/discussions/{}?resolved={resolved}",
                Self::mr_url(project, number),
                encode_component(discussion)
            );
            let r = self.http.send_json(Method::Put, &url, &json!({})).await?;
            let d = json::discussion(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "discussion"))?;
            Ok(ThreadState { resolved: d.resolved, resolved_by: d.resolved_by })
        })
    }
    // --- end comment actions ---

    // --- review comments ---
    pub(super) fn review_diff<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDiff> {
        Box::pin(async move {
            let url = Self::mr_url(project, number);
            let mr: Value = self.http.get(&url).await?.json(&self.host)?;
            let refs = json::diff_refs(&mr).ok_or_else(|| {
                GbError::new(
                    GbErrorKind::InvalidInput,
                    format!("GitLab hasn't worked out !{number}'s diff yet: try again in a moment"),
                )
            })?;
            let diffs = self.http.get_pages(&format!("{url}/diffs?per_page=100"), REVIEW_DIFF_PAGES).await?;
            Ok(ReviewDiff { refs, files: json::review_files(&diffs) })
        })
    }

    /// A 404 on the drafts (the MR itself was found) is a GitLab without the list: no drafts, and
    /// none to add, rather than an error that fails the session's poll.
    pub(super) fn review_drafts<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDrafts> {
        Box::pin(async move {
            let url = Self::mr_url(project, number);
            let mr: Value = self.http.get(&Self::detail_url(project, number)).await?.json(&self.host)?;
            let refs = json::diff_refs(&mr);
            let list = match self.http.get_pages(&format!("{url}/draft_notes?per_page=100"), DRAFT_PAGES).await {
                Ok(list) => list,
                Err(e) if e.kind == GbErrorKind::NotFound => {
                    return Ok(ReviewDrafts { refs, drafts: Vec::new(), pending_review: None, can_draft: false });
                }
                Err(e) => return Err(e),
            };
            Ok(ReviewDrafts {
                refs,
                drafts: list.iter().filter_map(json::draft).collect(),
                pending_review: None,
                can_draft: true,
            })
        })
    }

    /// A draft note with the comment's position. A GitLab that drops the position (before 16.3)
    /// keeps a general draft instead: that one is deleted again and the write refused.
    pub(super) fn add_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let url = format!("{}/draft_notes", Self::mr_url(project, number));
            let r = self
                .http
                .send_json(
                    Method::Post,
                    &url,
                    &json!({ "note": comment.body, "position": json::position_json(comment) }),
                )
                .await
                .map_err(line_refused)?;
            let d = json::draft(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "draft note"))?;
            if d.position.is_none() {
                if let Err(e) = self.http.delete(&format!("{url}/{}", d.id)).await {
                    tracing::warn!(
                        "couldn't take back draft {} on {}, kept without its line: {}",
                        d.id,
                        self.host,
                        e.message
                    );
                }
                return Err(GbError::new(GbErrorKind::InvalidInput, gitvolt_core::forge::review::OLD_GITLAB_DRAFTS));
            }
            Ok(d)
        })
    }

    /// No position in the answer, as GitHub's: the caller keeps its own (an edit doesn't move it).
    pub(super) fn edit_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        id: &'a str,
        body: &'a str,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let r = self
                .http
                .send_json(Method::Put, &Self::draft_url(project, number, id)?, &json!({ "note": body }))
                .await?;
            let d = json::draft(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "draft note"))?;
            Ok(ReviewDraft { position: None, ..d })
        })
    }

    pub(super) fn delete_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        id: &'a str,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http.delete(&Self::draft_url(project, number, id)?).await?;
            Ok(())
        })
    }

    /// `bulk_publish`, then the event as the composer sends it (`review`): approve, request
    /// changes, the summary. Once the drafts are in, a refused event is said in the outcome, not
    /// as a failure (the drafts can't be sent twice).
    pub(super) fn submit_review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, SubmitOutcome> {
        Box::pin(async move {
            self.http
                .send_json(
                    Method::Post,
                    &format!("{}/draft_notes/bulk_publish", Self::mr_url(project, number)),
                    &json!({}),
                )
                .await?;
            let mut out = SubmitOutcome::default();
            let has_body = !review.body.trim().is_empty();
            if review.event == ReviewEvent::Comment && !has_body {
                return Ok(out);
            }
            // The event's parts one by one, so the outcome says which went in (a retry sends
            // only what is left).
            let note = NewNote { discussion: None, body: review.body.clone() };
            let r: Result<(), GbError> = async {
                match review.event {
                    ReviewEvent::Comment => {
                        self.reply(project, number, &note).await?;
                        out.body_posted = true;
                        out.event_sent = true;
                    }
                    ReviewEvent::Approve => {
                        self.approve(project, number).await?;
                        out.event_sent = true;
                        if has_body {
                            self.reply(project, number, &note).await?;
                            out.body_posted = true;
                        }
                    }
                    ReviewEvent::RequestChanges => {
                        self.request_changes_steps(project, number, &review.body, true, &mut out).await?
                    }
                }
                Ok(())
            }
            .await;
            if let Err(e) = r {
                out.event_error = Some(e.message);
            }
            Ok(out)
        })
    }

    pub(super) fn discard_review<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, u32> {
        Box::pin(async move {
            let url = format!("{}/draft_notes", Self::mr_url(project, number));
            let ids: Vec<u64> = self
                .http
                .get_pages(&format!("{url}?per_page=100"), DRAFT_PAGES)
                .await?
                .iter()
                .filter_map(|d| d["id"].as_u64())
                .collect();
            for (done, id) in ids.iter().enumerate() {
                if let Err(e) = self.http.delete(&format!("{url}/{id}")).await {
                    return Err(GbError::new(
                        e.kind,
                        format!("Deleted {done} of {} pending comments: {}", ids.len(), e.message),
                    ));
                }
            }
            Ok(ids.len() as u32)
        })
    }

    pub(super) fn comment_now<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ForgeDiscussion> {
        Box::pin(async move {
            let url = format!("{}/discussions", Self::mr_url(project, number));
            let r = self
                .http
                .send_json(
                    Method::Post,
                    &url,
                    &json!({ "body": comment.body, "position": json::position_json(comment) }),
                )
                .await
                .map_err(line_refused)?;
            json::discussion(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "discussion"))
        })
    }
    // --- end review comments ---
}

impl GitLabProvider {
    /// `…/draft_notes/<id>`; an id that isn't a number is never asked.
    fn draft_url(project: &ForgeProject, number: u64, id: &str) -> Result<String, GbError> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(GbError::new(GbErrorKind::InvalidInput, "GitLab has no such draft"));
        }
        Ok(format!("{}/draft_notes/{id}", Self::mr_url(project, number)))
    }

    /// GitLab's request changes, step by step (its REST API has no review state): the
    /// summary note when there is one, then the user's approval withdrawn (not approved, a 404,
    /// is fine), then with `set_state` the reviewer state set to requested changes (GraphQL's
    /// `mergeRequestRequestChanges`; a server without it, or one that refuses it, leaves it at
    /// that: `fallback`). `out` says which parts went in, so after a refused step a retry sends
    /// only what's left. The composer's review, the pending review's submit and the plain
    /// request changes all go through here.
    pub(super) async fn request_changes_steps(
        &self,
        project: &ForgeProject,
        number: u64,
        body: &str,
        set_state: bool,
        out: &mut SubmitOutcome,
    ) -> Result<(), GbError> {
        let url = Self::mr_url(project, number);
        if !body.trim().is_empty() {
            self.http.send_json(Method::Post, &format!("{url}/notes"), &json!({ "body": body })).await?;
            out.body_posted = true;
        }
        match self.http.send_json(Method::Post, &format!("{url}/unapprove"), &json!({})).await {
            Ok(_) => {}
            Err(e) if e.kind == GbErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        out.event_sent = true;
        if set_state {
            let set = self
                .graphql(REQUEST_CHANGES_MUTATION, json!({ "path": project.path, "iid": number.to_string() }))
                .await;
            out.fallback = !set.is_ok_and(|v| json::mutation_ok(&v, "mergeRequestRequestChanges"));
        }
        Ok(())
    }

    // --- comment actions ---
    /// Each note's award emoji, from `NOTE_AWARDS_QUERY` (one request per 100 notes, not one per
    /// note), best effort: a GitLab that can't answer it leaves them without. What it answered
    /// last stands while the discussions all came back unchanged (`rest_same`), nothing was
    /// written since, and for `AWARDS_REFRESH` at most.
    async fn fill_awards(&self, project: &ForgeProject, number: u64, ds: &mut [ForgeDiscussion], rest_same: bool) {
        if !ds.iter().any(|d| d.notes.iter().any(|n| !n.system)) {
            return;
        }
        let kept = {
            let kept = self.awards.lock().expect("awards poisoned");
            kept.get(&(project.id, number))
                .filter(|k| rest_same && k.writes == self.http.writes() && k.at.elapsed() < AWARDS_REFRESH)
                .map(|k| k.found.clone())
        };
        let mut found = match kept {
            Some(f) => f,
            None => match self.ask_awards(project, number).await {
                Some(f) => f,
                None => return,
            },
        };
        for n in ds.iter_mut().flat_map(|d| d.notes.iter_mut()) {
            if let Some(r) = found.remove(&n.id) {
                n.reactions = r;
            }
        }
    }

    /// `NOTE_AWARDS_QUERY`'s pages: note id → its awards, kept (`awards`). `None`: GitLab didn't answer.
    async fn ask_awards(&self, project: &ForgeProject, number: u64) -> Option<HashMap<String, Vec<ForgeReaction>>> {
        let writes = self.http.writes();
        let me = self.me().await.ok().map(|u| u.id);
        let mut found: HashMap<String, Vec<ForgeReaction>> = HashMap::new();
        let mut after: Option<String> = None;
        for _ in 0..AWARD_PAGES {
            let v = self
                .graphql(NOTE_AWARDS_QUERY, json!({ "path": project.path, "iid": number.to_string(), "after": after }))
                .await
                .ok()?;
            let (page, next) = json::note_awards(&v, me)?;
            found.extend(page);
            match next {
                Some(c) => after = Some(c),
                None => break,
            }
        }
        self.awards
            .lock()
            .expect("awards poisoned")
            .insert((project.id, number), KeptAwards { found: found.clone(), at: std::time::Instant::now(), writes });
        Some(found)
    }

    /// `…/merge_requests/<iid>/notes/<id>`: a note of any discussion.
    fn note_url(project: &ForgeProject, number: u64, note: &NoteRef) -> Result<String, GbError> {
        if note.note.is_empty() || !note.note.bytes().all(|b| b.is_ascii_digit()) {
            return Err(GbError::new(GbErrorKind::InvalidInput, "GitLab has no such comment"));
        }
        Ok(format!("{}/notes/{}", Self::mr_url(project, number), note.note))
    }
    // --- end comment actions ---
}

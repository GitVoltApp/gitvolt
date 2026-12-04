//! Network operations (clone, fetch). Both run with no timeout, stream progress
//! as `opProgress`, can be cancelled (`cancelOp`: git is killed as a process group), and use
//! askpass. They run detached from any terminal, so every prompt reaches
//! askpass or fails at once: nothing waits on a tty.
//!
//! Fetch is allowed. It writes remote-tracking refs and objects, never the working
//! tree, the index, local branches or config; `--no-prune-tags` keeps a `fetch.pruneTags`
//! config from deleting local tags behind the user's back.

use crate::api::Api;
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{AppEvent, EventBus, OpKind, OpOutcome};
use crate::git::GitInvocation;
use crate::ops::{OpEntry, OpId};
use crate::payload::RepoSummary;
use gix::bstr::ByteSlice;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub phase: String,
    pub percent: Option<u8>,
}

/// One git progress line (`Receiving objects:  45% (450/1000), ...`, `Fetching origin`).
pub fn parse_progress(line: &str) -> Option<Progress> {
    let line = line.trim();
    let line = line.strip_prefix("remote:").map(str::trim).unwrap_or(line);
    if let Some((phase, rest)) = line.split_once(':') {
        let rest = rest.trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let is_phase = !phase.is_empty() && phase.chars().all(|c| c.is_ascii_alphabetic() || c == ' ');
        if is_phase && !digits.is_empty() && rest[digits.len()..].starts_with('%') {
            let percent = digits.parse::<u8>().ok().map(|p| p.min(100));
            return Some(Progress { phase: phase.trim().to_string(), percent });
        }
    }
    line.starts_with("Fetching ").then(|| Progress { phase: line.to_string(), percent: None })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SkipReason {
    /// The action queue is busy, or a user op cancelled this background fetch.
    Busy,
    /// A GitVolt-started fetch needed credentials; the next user-started op prompts.
    AuthRequired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase")]
#[ts(export)]
pub enum FetchOutcome {
    Done {
        changed: bool,
        /// Its `remote:` lines, counted for the toast.
        server: crate::write::remote_output::RemoteSummary,
        /// The op, so the toast's "Server output" link opens its Activity entry.
        #[ts(type = "number")]
        op: u64,
    },
    Skipped {
        reason: SkipReason,
    },
}

/// The host of a git URL or scp-like address, without any userinfo (a token never reaches a reason).
fn url_host(url: &str) -> Option<String> {
    if crate::remotes::is_local_on_windows(url) {
        return None;
    }
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("").split(':').next().unwrap_or("");
    (!host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))).then(|| host.to_string())
}

/// A short plain reason for one remote's stderr block.
fn fetch_reason(block: &str) -> String {
    use crate::error::{GbErrorKind, classify_stderr};
    if classify_stderr(block) == GbErrorKind::AuthFailed {
        return "authentication failed".into();
    }
    if block.contains("does not appear to be a git repository") || block.contains("not found") {
        return "repository not found".into();
    }
    let host = block.lines().find_map(|l| {
        if let Some(h) =
            l.split("Could not resolve host: ").nth(1).or_else(|| l.split("Could not resolve hostname ").nth(1))
        {
            return url_host(h.split([':', ' ']).next().unwrap_or(""));
        }
        let u = l.split("unable to access '").nth(1)?.split('\'').next()?;
        url_host(u)
    });
    match host {
        Some(h) => format!("couldn't reach {h}"),
        None => "couldn't reach the remote".into(),
    }
}

/// The remotes a `git fetch --all` reported failing (`error: Could not fetch <name>`), each with
/// the reason from the stderr since its `Fetching <name>` line.
pub(crate) fn failed_remotes(stderr: &str) -> Vec<crate::error::FailedRemote> {
    let mut out = Vec::new();
    let mut block = String::new();
    for l in stderr.lines() {
        if l.starts_with("Fetching ") {
            block.clear();
        } else if let Some(name) =
            l.strip_prefix("error: Could not fetch ").or_else(|| l.strip_prefix("error: could not fetch "))
        {
            out.push(crate::error::FailedRemote { name: name.trim().to_string(), reason: fetch_reason(&block) });
            block.clear();
        } else {
            block.push_str(l);
            block.push('\n');
        }
    }
    out
}

/// Every ref and what it points at, to tell whether a fetch moved anything.
fn ref_state(repo: &gix::ThreadSafeRepository) -> Result<BTreeMap<String, String>, GbError> {
    let repo = repo.to_thread_local();
    let mut out = BTreeMap::new();
    for r in repo.references().map_err(gix_err)?.all().map_err(gix_err)? {
        let Ok(r) = r else { continue };
        let target = match r.target() {
            gix::refs::TargetRef::Object(id) => id.to_string(),
            gix::refs::TargetRef::Symbolic(name) => format!("ref: {}", name.as_bstr()),
        };
        out.insert(r.name().as_bstr().to_string(), target);
    }
    Ok(out)
}

pub(crate) async fn ref_state_async(repo: gix::ThreadSafeRepository) -> Result<BTreeMap<String, String>, GbError> {
    tokio::task::spawn_blocking(move || ref_state(&repo))
        .await
        .map_err(|e| GbError::other(format!("ref snapshot failed: {e}")))?
}

/// Forwards progress lines as `opProgress` events until the sender is dropped: at most one per
/// `progress::TICK`, plus each phase's last state when the next one starts, and the last at the
/// end. Each event replaces the UI's ops store, and a fast fetch steps through a few hundred
/// percents in well under a second.
fn forward_progress(bus: EventBus, op: OpId) -> (mpsc::UnboundedSender<String>, tokio::task::JoinHandle<()>) {
    forward_progress_to(bus, op, None)
}

/// A progress line's phase as Activity collapses them (`appendCapped` in `ui/src/app/ops.ts`,
/// `^(.*?):\s+\d{1,3}% \(`, so `remote: ` stays in the phase): a run of one phase's lines shows
/// as its last.
fn collapsed_phase(line: &str) -> Option<&str> {
    line.match_indices(':').find_map(|(at, _)| {
        let after = &line[at + 1..];
        let rest = after.trim_start();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        (rest.len() < after.len() && (1..=3).contains(&digits) && rest[digits..].starts_with("% ("))
            .then(|| &line[..at])
    })
}

/// `forward_progress_to`'s state: what's due at the next tick.
struct Thinned {
    bus: EventBus,
    op: OpId,
    also: Option<mpsc::UnboundedSender<String>>,
    /// The last progress sent, and the newest one not sent yet.
    sent: Option<Progress>,
    pending: Option<Progress>,
    /// The newest output line of a run of one phase's progress, not sent yet.
    held: Option<String>,
    last_flush: Option<tokio::time::Instant>,
}

impl Thinned {
    fn emit(&mut self, p: Progress) {
        self.bus.emit(AppEvent::OpProgress { op: self.op, phase: p.phase.clone(), percent: p.percent, step: None });
        self.sent = Some(p);
    }

    fn send(&self, line: String) {
        if let Some(out) = &self.also {
            let _ = out.send(line);
        }
    }

    fn flush(&mut self) {
        if let Some(p) = self.pending.take() {
            self.emit(p);
        }
        if let Some(l) = self.held.take() {
            self.send(l);
        }
        self.last_flush = Some(tokio::time::Instant::now());
    }

    /// When the held state must go out; `None`: nothing held.
    fn due(&self) -> Option<tokio::time::Instant> {
        if self.pending.is_none() && self.held.is_none() {
            return None;
        }
        Some(self.last_flush.map_or_else(tokio::time::Instant::now, |at| at + crate::write::progress::TICK))
    }

    fn line(&mut self, line: String) {
        if let Some(p) = parse_progress(&line)
            && self.pending.as_ref().or(self.sent.as_ref()) != Some(&p)
        {
            // A new phase: the last one's final state goes first.
            if let Some(prev) = self.pending.take_if(|prev| prev.phase != p.phase) {
                self.emit(prev);
            }
            self.pending = Some(p);
        }
        if self.also.is_some() {
            match collapsed_phase(&line) {
                Some(phase) if self.held.as_deref().and_then(collapsed_phase) == Some(phase) => self.held = Some(line),
                Some(_) => {
                    if let Some(l) = self.held.replace(line) {
                        self.send(l);
                    }
                }
                None => {
                    if let Some(l) = self.held.take() {
                        self.send(l);
                    }
                    self.send(line);
                }
            }
        }
        if self.due().is_some_and(|at| at <= tokio::time::Instant::now()) {
            self.flush();
        }
    }
}

// --- pull's fetch ---
/// `forward_progress`, also passing the lines on to `also` (a write's Activity output). Its
/// progress lines are thinned like the events: a run of one phase's lines sends one at most every
/// `TICK`, and always its last, the one Activity keeps; any other line goes at once, in order.
pub(crate) fn forward_progress_to(
    bus: EventBus,
    op: OpId,
    also: Option<mpsc::UnboundedSender<String>>,
) -> (mpsc::UnboundedSender<String>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let task = tokio::spawn(async move {
        let mut t = Thinned { bus, op, also, sent: None, pending: None, held: None, last_flush: None };
        loop {
            let line = match t.due() {
                Some(due) => tokio::select! {
                    l = rx.recv() => l,
                    () = tokio::time::sleep_until(due) => {
                        t.flush();
                        continue;
                    }
                },
                None => rx.recv().await,
            };
            match line {
                Some(l) => t.line(l),
                None => break,
            }
        }
        t.flush();
    });
    (tx, task)
}

fn is_empty_dir(p: &Path) -> bool {
    std::fs::read_dir(p).map(|mut d| d.next().is_none()).unwrap_or(false)
}

/// The outermost directory on the way to `dest` (itself included) that doesn't exist yet: what a
/// failed clone must remove to leave nothing behind. `None` when `dest` already exists.
fn first_missing(dest: &Path) -> Option<PathBuf> {
    let mut missing = None;
    for a in dest.ancestors() {
        if a.exists() {
            break;
        }
        missing = Some(a.to_path_buf());
    }
    missing
}

/// After a failed or cancelled clone: removes `dest` (the clone's own folder), then each folder
/// the clone created on the way to it, up to `top`, only while it's empty, so anything someone
/// else put there meanwhile (a file, another clone) survives. `top: None` means `dest` already
/// existed (empty): it's emptied again, not removed.
fn remove_failed_clone(dest: &Path, top: Option<&Path>) {
    let Some(top) = top else {
        for entry in std::fs::read_dir(dest).into_iter().flatten().flatten() {
            let p = entry.path();
            let _ = if entry.file_type().is_ok_and(|t| t.is_dir()) {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
        }
        return;
    };
    let _ = std::fs::remove_dir_all(dest);
    for dir in dest.ancestors().skip(1) {
        if !dir.starts_with(top) || std::fs::remove_dir(dir).is_err() {
            break;
        }
    }
}

/// A clone or fetch whose credential prompt the user cancelled fails with an auth error; it's
/// reported as cancelled. Only an auth error: a later failure (a second key
/// authenticated, then the push was rejected) shows as itself. A prompt cancelled by "Use SSH
/// instead" says which remotes to switch (`ErrorDetail::UseSsh`).
pub(crate) fn user_cancelled(e: GbError, op: &OpEntry) -> GbError {
    if !prompt_dismissed(&e, op) {
        return e;
    }
    let switches = op.ssh_switches();
    let detail = if switches.is_empty() {
        e.detail.clone()
    } else {
        Some(crate::error::ErrorDetail::UseSsh { remotes: switches })
    };
    GbError { kind: GbErrorKind::Cancelled, message: "Cancelled".into(), detail, ..e }
}

/// `e` is the auth failure of a credential prompt the user dismissed.
fn prompt_dismissed(e: &GbError, op: &OpEntry) -> bool {
    e.kind == GbErrorKind::AuthFailed && op.prompt_cancelled()
}

/// Never the `ext::` transport (it runs an arbitrary command), whatever the config says.
pub(crate) const NO_EXT: [&str; 2] = ["-c", "protocol.ext.allow=never"];

/// The command as the activity log shows it: `git` and its argv (no environment), through
/// the redactor so a URL's credentials never reach the log.
pub(crate) fn display_command(args: &[&str]) -> String {
    crate::redact::redact(&format!("git {}", args.join(" ")))
}

/// Notes on `op` the remotes it talks to (`names`, else every remote in `fetch --all`'s order),
/// so a credential prompt can say which one it's about. Only a user's op prompts.
pub(crate) fn note_op_remotes(op: &OpEntry, root: &Path, names: Option<&[String]>, direction: gix::remote::Direction) {
    if !op.interactive {
        return;
    }
    let Ok(repo) = gix::open(root) else { return };
    let names = names.map_or_else(|| crate::remotes::remote_names_in_order(&repo), <[String]>::to_vec);
    op.set_remotes(crate::remotes::op_remotes(&repo, &names, direction));
}

/// The remotes a fetch of `remote` (else every remote) fetched.
fn fetched(workdir: &Path, remote: Option<&String>) -> Vec<String> {
    remote.map_or_else(|| crate::remote_tags::fetch_all_remotes(workdir), |r| vec![r.clone()])
}

impl Api {
    /// `git fetch --all` for repo `id`, with git's own upkeep after it, as a plain `git fetch` (`git maintenance run --auto` repacks only when
    /// git decides to; without it every fetch left one more pack behind; the user's call, over the earlier
    /// hands-off rule). `background` fetches are GitVolt-started: they
    /// never prompt, and a credential prompt makes them `skipped: authRequired`.
    ///
    /// Not behind the harness's write guard, like a clone: neither touches
    /// the worktree, the index or a local branch (a fetch writes remote-tracking refs, a clone
    /// only a folder of its own), and the e2e specs open and clone repositories outside the
    /// marked fixture root.
    #[cfg(test)] // the dispatch calls `fetch_remote`; tests keep the short form
    pub(crate) async fn fetch(&self, id: u32, background: bool) -> Result<FetchOutcome, GbError> {
        self.fetch_remote(id, background, None, None).await
    }

    /// Deletes every compare ref (`forge::COMPARE_REFS`; the UI's `dropCompareRefs`): the Compare
    /// that fetched its MR/PR's head ended, and without the ref the graph no longer draws a merged
    /// MR's commits once its branch is gone. Housekeeping, as fetch's own deletes: no op, no
    /// journal entry, no toast; `refsUpdated` when one went.
    pub(crate) async fn drop_compare_refs(&self, id: u32) -> Result<(), GbError> {
        let h = self.handle(id)?;
        if self.clear_compare_refs(&h.repo, &h.workdir).await? {
            self.bus.emit(AppEvent::RefsUpdated { repo: id });
        }
        Ok(())
    }

    /// `drop_compare_refs` without the event (a repository just opened has no graph yet): whether
    /// there was one.
    pub(crate) async fn clear_compare_refs(
        &self,
        repo: &gix::ThreadSafeRepository,
        workdir: &Path,
    ) -> Result<bool, GbError> {
        let repo = repo.clone();
        let names = tokio::task::spawn_blocking(move || -> Result<Vec<String>, GbError> {
            let repo = repo.to_thread_local();
            let platform = repo.references().map_err(gix_err)?;
            let refs = platform.prefixed(crate::forge::COMPARE_REFS.as_bytes()).map_err(gix_err)?;
            Ok(refs.flatten().map(|r| r.name().as_bstr().to_string()).collect())
        })
        .await
        .map_err(|e| GbError::other(format!("ref read failed: {e}")))??;
        self.delete_refs(workdir, &names).await?;
        Ok(!names.is_empty())
    }

    /// `git update-ref -d` of each of `names`.
    async fn delete_refs(&self, workdir: &Path, names: &[String]) -> Result<(), GbError> {
        for name in names {
            self.cli.run(GitInvocation::new(workdir, ["update-ref", "-d", "--end-of-options", name.as_str()])).await?;
        }
        Ok(())
    }

    /// `fetch`, of `remote` only when given (a remote just added), else `--all`.
    pub(crate) async fn fetch_remote(
        &self,
        id: u32,
        background: bool,
        remote: Option<String>,
        mr_head: Option<crate::forge::MrHead>,
    ) -> Result<FetchOutcome, GbError> {
        let h = self.handle(id)?;
        // An MR/PR's head is fetched from a named remote only.
        let refspec = match (&remote, mr_head) {
            (Some(r), Some(m)) => Some(m.refspec(r)),
            (None, Some(_)) => {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    "Fetching a merge request's head needs its remote",
                ));
            }
            _ => None,
        };
        if let Some(r) = &remote {
            // A fresh read of the config: a remote added outside GitVolt counts too.
            let fresh = gix::open(&h.workdir).map_err(gix_err)?;
            let known = fresh.remote_names().into_iter().any(|n| n.to_str_lossy() == r.as_str());
            if !known {
                return Err(GbError::new(GbErrorKind::NotFound, format!("No remote {r}")));
            }
        }
        let writes = self.repo_writes(&h);
        let op = self.ops.begin(OpKind::Fetch, Some(id), !background);
        note_op_remotes(&op, &h.workdir, remote.as_ref().map(std::slice::from_ref), gix::remote::Direction::Fetch);
        // A background fetch isn't a queue item: it runs only when the queue is
        // idle, and a user op cancels it. A user's fetch is one: it holds the
        // running slot, never the write lock.
        let (_background, slot) = if background {
            match writes.queue.try_background(op.cancel.clone()) {
                Some(bg) => (Some(bg), None),
                None => return Ok(FetchOutcome::Skipped { reason: SkipReason::Busy }),
            }
        } else {
            // Cancelled while it waits (`cancelOp`, or the queue's ×), it leaves the queue at
            // once: `Cancelled`, which the UI keeps quiet, with no op started.
            let ticket =
                writes.queue.enqueue(&format!("fetch {}", h.name), OpKind::Fetch, op.id).cancel_on(op.cancel.clone());
            (None, Some(writes.queue.turn(ticket).await?))
        };
        self.bus.emit(AppEvent::OpStarted {
            op: op.id,
            kind: OpKind::Fetch,
            repo: Some(id),
            label: h.name.clone(),
            interactive: op.interactive,
        });
        let mut command = None;
        let res = async {
            let before = ref_state_async(h.repo.clone()).await?;
            let prune = if self.store.with_settings(|s| s.prune) { "--prune" } else { "--no-prune" };
            let (tx, progress) = forward_progress(self.bus.clone(), op.id);
            // A background fetch leaves FETCH_HEAD alone: a `git fetch <remote> <branch>` the user
            // ran by hand (then `git merge FETCH_HEAD`) isn't replaced behind their back, and a
            // failed background fetch doesn't empty it (git ≥ 2.29; the minimum is 2.40).
            let fetch_head = background.then_some("--no-write-fetch-head");
            // One remote (named last, after the options), or every remote.
            let target: Vec<&str> = match &remote {
                Some(r) => ["--end-of-options", r.as_str()].into_iter().chain(refspec.as_deref()).collect(),
                None => vec!["--all"],
            };
            let args: Vec<&str> = ["fetch", prune, "--no-prune-tags"]
                .into_iter()
                .chain(fetch_head)
                .chain(["--progress"])
                .chain(target)
                .collect();
            command = Some(display_command(&args));
            let inv = GitInvocation::new(&h.workdir, NO_EXT.into_iter().chain(args))
                .timeout(None)
                .cancel(op.cancel.clone())
                .detach_terminal()
                .stream_stderr(tx)
                .envs(self.net_env(op.id))
                .env("GIT_NO_LAZY_FETCH", "0") // a network op may lazy-fetch (a clone's checkout needs it)
                // Every queued user op cancels a background fetch: SIGTERM first,
                // so git drops its ref locks rather than leaving them for the next fetch.
                .term_grace(crate::git::WRITE_TERM_GRACE);
            let mut out = self.cli.run(inv).await;
            let _ = progress.await;
            let server = crate::write::remote_output::capture(self, op.id, &mut out);
            out?;
            // One Compare at a time: the MR heads fetched before it go, so none piles up.
            if let (Some(r), Some(m)) = (&remote, mr_head) {
                let keep = m.local_ref(r);
                let older: Vec<String> = before
                    .keys()
                    .filter(|n| n.starts_with(crate::forge::COMPARE_REFS) && **n != keep)
                    .cloned()
                    .collect();
                self.delete_refs(&h.workdir, &older).await?;
            }
            Ok::<(bool, _), GbError>((ref_state_async(h.repo.clone()).await? != before, server))
        }
        .await;
        // A background fetch that changed nothing lists only the remotes whose tag list is
        // unknown or old (`remote_tags::STALE_AFTER`): not a second connection to every remote
        // every interval.
        let to_list = |remotes: Vec<String>, changed: bool| {
            if background && !changed {
                self.remote_tags.stale(&h.common_dir, remotes, std::time::Instant::now())
            } else {
                remotes
            }
        };
        let tags_changed = match &res {
            // A Compare's MR head isn't a fetch of the remote.
            _ if mr_head.is_some() || op.auth_denied() => false,
            Ok((changed, _)) => {
                self.refresh_remote_tags(&h, id, &to_list(fetched(&h.workdir, remote.as_ref()), *changed), &op.cancel)
                    .await
            }
            // `fetch --all` goes on past a remote it can't fetch: the others' tags are still listed.
            Err(e) if e.kind != GbErrorKind::Cancelled && remote.is_none() => {
                let failed = e.stderr.as_deref().map(failed_remotes).unwrap_or_default();
                let fetched: Vec<String> =
                    fetched(&h.workdir, None).into_iter().filter(|r| !failed.iter().any(|f| &f.name == r)).collect();
                !failed.is_empty() && self.refresh_remote_tags(&h, id, &to_list(fetched, false), &op.cancel).await
            }
            Err(_) => false,
        };
        let (outcome, result) = match res {
            Ok((changed, server)) => {
                // A tag list that changed changes the tag chips too.
                if changed || tags_changed {
                    self.bus.emit(AppEvent::RefsUpdated { repo: id });
                }
                (OpOutcome::Ok, Ok(FetchOutcome::Done { changed, server, op: op.id }))
            }
            // Cancelled by a user op: the next interval retries; nothing to show.
            // Any other cancel of a background fetch (no UI offers one: it shows nowhere)
            // reports the same, since the token can't tell who cancelled it.
            Err(e) if background && e.kind == GbErrorKind::Cancelled && !op.prompt_cancelled() => {
                (OpOutcome::Skipped, Ok(FetchOutcome::Skipped { reason: SkipReason::Busy }))
            }
            Err(e) if e.kind == GbErrorKind::Cancelled || prompt_dismissed(&e, &op) => {
                (OpOutcome::Cancelled, Err(user_cancelled(e, &op)))
            }
            Err(_) if op.auth_denied() => {
                (OpOutcome::Skipped, Ok(FetchOutcome::Skipped { reason: SkipReason::AuthRequired }))
            }
            Err(e) => {
                if tags_changed {
                    self.bus.emit(AppEvent::RefsUpdated { repo: id });
                }
                let remotes = e.stderr.as_deref().map(failed_remotes).unwrap_or_default();
                (
                    OpOutcome::Failed,
                    Err(if remotes.is_empty() {
                        e
                    } else {
                        e.with_detail(crate::error::ErrorDetail::FetchFailed { remotes })
                    }),
                )
            }
        };
        let message = result.as_ref().err().map(|e| e.message.clone());
        self.bus.emit(AppEvent::OpFinished {
            op: op.id,
            kind: OpKind::Fetch,
            repo: Some(id),
            outcome,
            message,
            command,
        });
        if let Some(slot) = slot {
            slot.finish(result.as_ref().err(), &[]);
        }
        result
    }

    /// `git clone` into `dest`, then opens it. `dest` must be absolute and must not
    /// exist, or be an empty directory. A failed or cancelled clone removes every folder it
    /// created (an existing empty one is emptied again, not removed).
    pub(crate) async fn clone_repo(&self, url: String, dest: String) -> Result<RepoSummary, GbError> {
        let dest_path = PathBuf::from(&dest);
        if !dest_path.is_absolute() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "The destination must be an absolute path"));
        }
        let created = first_missing(&dest_path);
        if created.is_none() && !is_empty_dir(&dest_path) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{dest} already exists and isn't an empty directory"),
            ));
        }
        let parent = dest_path
            .parent()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "The destination has no parent directory"))?;
        std::fs::create_dir_all(parent)?;
        // git runs from `/`, never from a folder a clone created: a concurrent clone's cleanup may
        // remove one while it's still empty, and git can't work from a deleted cwd ("Unable to
        // read current working directory"). The URL and `dest` are absolute (the UI only takes
        // absolute ones), so the cwd changes nothing else.
        let cwd = PathBuf::from("/");
        let op = self.ops.begin(OpKind::Clone, None, true);
        self.bus.emit(AppEvent::OpStarted {
            op: op.id,
            kind: OpKind::Clone,
            repo: None,
            label: dest.clone(),
            interactive: op.interactive,
        });
        let (tx, progress) = forward_progress(self.bus.clone(), op.id);
        let args = ["clone", "--progress", "--", url.as_str(), dest.as_str()];
        let command = Some(display_command(&args));
        let inv = GitInvocation::new(cwd, NO_EXT.into_iter().chain(args))
            .timeout(None)
            .cancel(op.cancel.clone())
            .detach_terminal()
            .stream_stderr(tx)
            .envs(self.net_env(op.id))
            .env("GIT_NO_LAZY_FETCH", "0") // a network op may lazy-fetch (a clone's checkout needs it)
            .term_grace(crate::git::WRITE_TERM_GRACE); // git removes its own junk on SIGTERM
        let res = self.cli.run(inv).await;
        let _ = progress.await;
        let (outcome, message) = match &res {
            Ok(_) => (OpOutcome::Ok, None),
            Err(e) if e.kind == GbErrorKind::Cancelled || prompt_dismissed(e, &op) => {
                (OpOutcome::Cancelled, Some("Cancelled".to_string()))
            }
            Err(e) => (OpOutcome::Failed, Some(e.message.clone())),
        };
        if res.is_err() {
            remove_failed_clone(&dest_path, created.as_deref());
        }
        self.bus.emit(AppEvent::OpFinished { op: op.id, kind: OpKind::Clone, repo: None, outcome, message, command });
        res.map_err(|e| user_cancelled(e, &op))?;
        self.open_repo(&dest).await
    }
}

#[cfg(test)]
mod tests;

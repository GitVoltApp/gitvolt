//! Inline review comments: the lines an MR's diff takes comments on, GitLab's
//! line codes, and the checks a comment's place passes before the forge is asked. The hub's
//! review calls are in this file too (`impl ForgeHub`).

use crate::error::{GbError, GbErrorKind};
use crate::forge::hub::ForgeHub;
use crate::forge::mrs::MrTarget;
use crate::forge::types::*;
use crate::forge::version_at_least;
use crate::git::{GitCli, GitInvocation};
use crate::payload::RemotePayload;
use crate::settings::SettingsStore;
use std::path::Path;
use std::sync::Arc;

pub const DOWN_THE_DIFF: &str = "A range runs down the diff, from its first line to its last";

fn refuse(message: &str) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, message)
}

/// The lines of one file's unified diff (from its first `@@`, as GitLab's `/diffs` and GitHub's
/// `patch` send it) that take a review comment: every line of every hunk, in order. Both forges
/// take comments only there.
pub fn commentable_lines(diff: &str) -> Vec<ReviewLine> {
    crate::write::patch::parse(diff.as_bytes())
        .hunks
        .iter()
        .flat_map(|h| h.numbered())
        .map(|(kind, old_line, new_line)| ReviewLine { kind, old_line, new_line })
        .collect()
}

/// The most of one file's diff GitHub loads, 20,000 lines or 500 KB: past it, it shows none
/// (https://docs.github.com/en/repositories/creating-and-managing-repositories/repository-limits).
/// GitLab collapses nothing that large (its hard limit is 500 KB at most).
const LOADABLE_LINES: usize = 20_000;
const LOADABLE_BYTES: u64 = 500 * 1024;

/// `git diff` as the forges run it: three lines of context, Myers, no hunks merged, the user's diff
/// config pinned (no external diff, textconv or colour; the indent heuristic, git's default).
const FORGE_DIFF: [&str; 11] = [
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "-U3",
    "--inter-hunk-context=0",
    "--diff-algorithm=myers",
    "--indent-heuristic",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// The lines of the files the forge sent no diff for (`ReviewFile::unsent`), from the repository's
/// own diff between `base` (the MR's merge base) and `head` (`FORGE_DIFF`), a rename's two paths as
/// the forge paired them. One past what GitHub loads, or binary, has none (`too_large`); one whose
/// commits aren't here stays `unsent`. A read: nothing is written.
pub(crate) async fn work_out_unsent(cli: &GitCli, root: &Path, base: &str, head: &str, files: &mut [ReviewFile]) {
    for f in files.iter_mut().filter(|f| f.unsent) {
        let mut args: Vec<String> = FORGE_DIFF.map(String::from).into();
        if f.old_path != f.path {
            args.extend([format!("{base}:{}", f.old_path), format!("{head}:{}", f.path)]);
        } else {
            args.extend(["--no-renames", base, head, "--", &f.path].map(String::from));
        }
        let inv = GitInvocation::new(root, args).env("GIT_LITERAL_PATHSPECS", "1").stdout_limit(LOADABLE_BYTES + 1);
        let out = match cli.run(inv).await {
            Ok(out) => out.stdout,
            Err(e) => {
                tracing::warn!("no local diff of {} for its review comments: {}", f.path, e.message);
                continue;
            }
        };
        let lines = commentable_lines(&String::from_utf8_lossy(&out));
        f.unsent = false;
        if out.len() as u64 > LOADABLE_BYTES || lines.is_empty() || lines.len() > LOADABLE_LINES {
            f.too_large = true;
        } else {
            f.lines = lines;
        }
    }
}

/// GitLab's default most of one file's diff (`diff_max_patch_bytes`): past it the forge may have
/// no diff for the file (`too_large`), which only it knows, its limit being the instance's.
pub(crate) const GITLAB_PATCH_BYTES: usize = 200 * 1024;
/// The most of an MR's whole diff worked out here; past it, the forge's is read instead.
const LOCAL_DIFF_BYTES: u64 = 64 * 1024 * 1024;

/// One file of the MR's diff worked out here, and its diff's size (`GITLAB_PATCH_BYTES`). Serde: a remote agent's
/// (`FactsAsk::FilesHere`).
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct FileHere {
    pub file: ReviewFile,
    pub bytes: usize,
}

/// Every file of the MR's diff from `base` (its merge base) to `head`, and the lines each takes a
/// comment on, from the repository's own diff made as the forges make theirs (`FORGE_DIFF`, renames
/// found as git's default does), so the forge's diff needn't be read. Binary, or past what GitHub
/// loads: `too_large`, as `work_out_unsent` has it. `None` when it can't be: a commit isn't here, a
/// path changed type (git shows it as two files), or the diff is past `LOCAL_DIFF_BYTES`. A read.
pub(crate) async fn files_here(cli: &GitCli, root: &Path, base: &str, head: &str) -> Option<Vec<FileHere>> {
    // One run: the list (`-z`: NUL-ended records), a NUL, then the patch (`-U3` implies it).
    let mut args: Vec<String> = FORGE_DIFF.map(String::from).into();
    args.extend(["-z", "--raw", "--numstat", "--no-abbrev", "--find-renames", base, head].map(String::from));
    let out = match cli.run(GitInvocation::new(root, args).stdout_limit(LOCAL_DIFF_BYTES + 1)).await {
        Ok(out) if out.stdout.len() as u64 <= LOCAL_DIFF_BYTES => out.stdout,
        Ok(_) => return None,
        Err(e) => {
            tracing::debug!("the MR's diff isn't worked out here: {}", e.message);
            return None;
        }
    };
    if out.is_empty() {
        return Some(Vec::new());
    }
    // No record holds an empty field, so the first two NULs in a row end the list.
    let split = out.windows(2).position(|w| w == b"\0\0")?;
    let (list, patch) = (&out[..=split], &out[split + 2..]);
    let changes = crate::diff::parse_raw_numstat(list).ok()?;
    if changes.iter().any(|c| !matches!(c.status, 'A' | 'D' | 'M' | 'R')) {
        return None;
    }
    // A section per file, in the list's order: a hunk's lines start with ' ', '+', '-' or '\\'.
    let mut starts = Vec::new();
    let mut at = 0;
    for line in patch.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    let sections: Vec<&[u8]> =
        starts.iter().enumerate().map(|(k, &s)| &patch[s..starts.get(k + 1).copied().unwrap_or(patch.len())]).collect();
    if sections.len() != changes.len() {
        tracing::warn!(
            "the MR's diff has {} sections for {} files: the forge's is read",
            sections.len(),
            changes.len()
        );
        return None;
    }
    Some(
        changes
            .into_iter()
            .zip(sections)
            .map(|(c, section)| {
                let lines = commentable_lines(&String::from_utf8_lossy(section));
                let too_large =
                    c.additions.is_none() || section.len() as u64 > LOADABLE_BYTES || lines.len() > LOADABLE_LINES;
                let file = ReviewFile {
                    old_path: c.old_path.unwrap_or_else(|| c.path.clone()),
                    lines: if too_large { Vec::new() } else { lines },
                    too_large,
                    unsent: false,
                    path: c.path,
                };
                FileHere { file, bytes: section.len() }
            })
            .collect(),
    )
}

/// GitLab's line code for `line` of `path` (the file's new path): `<SHA1 of the path>_<old>_<new>`
/// with the parser's numbers (https://docs.gitlab.com/api/discussions/, "Line code").
pub fn line_code(path: &str, line: &ReviewLine) -> String {
    let mut h = gix::hash::hasher(gix::hash::Kind::Sha1);
    h.update(path.as_bytes());
    let sha = h.try_finalize().expect("the SHA-1 of a path");
    format!("{}_{}_{}", sha.to_hex(), line.old_line, line.new_line)
}

/// What a comment must be before a forge is asked: some text, a file and the head it's against,
/// and a range that runs down the diff (its start before its end, in diff order).
pub fn check_comment(c: &NewReviewComment) -> Result<(), GbError> {
    if c.body.trim().is_empty() {
        return Err(refuse("Write a comment first"));
    }
    if c.anchor.path.is_empty() || c.refs.head_sha.is_empty() {
        return Err(refuse("Pick a line of the diff first"));
    }
    if let Some(s) = &c.anchor.start
        && (s == &c.anchor.end || s.old_line > c.anchor.end.old_line || s.new_line > c.anchor.end.new_line)
    {
        return Err(refuse(DOWN_THE_DIFF));
    }
    Ok(())
}

/// Forgejo refuses a change request without a message, line comments or not.
pub const FORGEJO_CHANGES_MESSAGE: &str = "Forgejo needs a message to request changes: say what to change";

/// The one rule for a review's message, the composer's (`review`) and the pending review's
/// (`submit_review`): with no drafts going in, Comment needs one, and so does Request changes,
/// except on GitLab. There request changes is just the approval withdrawn, and an empty one is the
/// retry of a part-way submit whose summary already went in (`SubmitOutcome::body_posted`). Forgejo
/// wants a message to request changes even with drafts going in (`review event … requires a body`).
/// Approve never needs one. `kind` is `None` before the target is known: only the refusals that
/// don't depend on it are made then, so they come before the forge is asked anything.
pub(crate) fn check_review_message(review: &ReviewSubmit, drafts: u32, kind: Option<ForgeKind>) -> Result<(), GbError> {
    let empty = review.body.trim().is_empty();
    if empty && review.event == ReviewEvent::RequestChanges && kind == Some(ForgeKind::Forgejo) {
        return Err(refuse(FORGEJO_CHANGES_MESSAGE));
    }
    if drafts > 0 || !empty {
        return Ok(());
    }
    match (review.event, kind) {
        (ReviewEvent::Comment, _) => Err(refuse("Write a comment first")),
        (ReviewEvent::RequestChanges, Some(k)) if k != ForgeKind::GitLab => Err(refuse("Say what to change first")),
        _ => Ok(()),
    }
}

/// GitLab takes a draft note's `position` from 16.3 (the 16.2 API docs list none on create):
/// https://archives.docs.gitlab.com/16.3/ee/api/draft_notes.html
pub const GITLAB_DRAFT_POSITIONS: (u32, u32) = (16, 3);
pub const OLD_GITLAB_DRAFTS: &str = "This GitLab keeps line comments in a review from version 16.3: use Comment now";

impl ForgeHub {
    /// Whether the account's forge keeps a draft's line: GitLab from 16.3. An unknown version is
    /// let through (the provider checks the answer kept the position).
    fn can_draft(&self, store: &Arc<SettingsStore>, t: &MrTarget) -> bool {
        if t.project.kind != ForgeKind::GitLab {
            return true;
        }
        let version = crate::forge::hub::account_by_key(&store.profile_accounts().forge_accounts, &t.key)
            .and_then(|a| a.version.clone());
        version.is_none_or(|v| version_at_least(&v, GITLAB_DRAFT_POSITIONS.0, GITLAB_DRAFT_POSITIONS.1))
    }

    /// The repository's MRs' forge, when the lines their comments take are worked out here
    /// (`files_here`): GitLab's and GitHub's are git's own diff. `None` for another forge, or none.
    pub async fn review_lines_here(&self, store: &Arc<SettingsStore>, remotes: &[RemotePayload]) -> Option<ForgeKind> {
        let kind = self.mr_target(store, remotes).await.ok()?.project.kind;
        matches!(kind, ForgeKind::GitLab | ForgeKind::GitHub).then_some(kind)
    }

    pub async fn review_diff(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<ReviewDiff, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.review_diff(&t.project, number).await;
        self.record(&t.key, &r);
        r
    }

    pub async fn review_drafts(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<ReviewDrafts, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.review_drafts(&t.project, number).await;
        self.record(&t.key, &r);
        let mut d = r?;
        d.can_draft &= self.can_draft(store, &t);
        Ok(d)
    }

    pub async fn add_draft(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        comment: NewReviewComment,
    ) -> Result<ReviewDraft, GbError> {
        check_comment(&comment)?;
        let t = self.mr_target(store, remotes).await?;
        if !self.can_draft(store, &t) {
            return Err(refuse(OLD_GITLAB_DRAFTS));
        }
        let r = t.provider.add_draft(&t.project, number, &comment).await;
        self.record(&t.key, &r);
        r
    }

    pub async fn edit_draft(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        id: String,
        body: String,
    ) -> Result<ReviewDraft, GbError> {
        if body.trim().is_empty() {
            return Err(refuse("A comment can't be empty: delete it instead"));
        }
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.edit_draft(&t.project, number, &id, &body).await;
        self.record(&t.key, &r);
        r
    }

    pub async fn delete_draft(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        id: String,
    ) -> Result<(), GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.delete_draft(&t.project, number, &id).await;
        self.record(&t.key, &r);
        r
    }

    /// Sends the pending review. Its drafts are counted first: with none, the message is as the
    /// composer's `review` needs it (`check_review_message`); with some, the drafts are the review.
    pub async fn submit_review(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        review: ReviewSubmit,
    ) -> Result<SubmitOutcome, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let pending = t.provider.review_drafts(&t.project, number).await;
        self.record(&t.key, &pending);
        let count = pending?.drafts.len() as u32;
        check_review_message(&review, count, Some(t.provider.kind()))?;
        let r = t.provider.submit_review(&t.project, number, &review).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r.map(|o| SubmitOutcome { published: count, ..o })
    }

    pub async fn discard_review(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<u32, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.discard_review(&t.project, number).await;
        self.record(&t.key, &r);
        r
    }

    pub async fn comment_now(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        comment: NewReviewComment,
    ) -> Result<ForgeDiscussion, GbError> {
        check_comment(&comment)?;
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.comment_now(&t.project, number, &comment).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(old: u32, new: u32) -> ReviewLine {
        ReviewLine { kind: LineKind::Context, old_line: old, new_line: new }
    }
    fn add(old: u32, new: u32) -> ReviewLine {
        ReviewLine { kind: LineKind::Added, old_line: old, new_line: new }
    }
    fn del(old: u32, new: u32) -> ReviewLine {
        ReviewLine { kind: LineKind::Removed, old_line: old, new_line: new }
    }

    #[test]
    fn every_line_of_every_hunk_takes_a_comment_numbered_as_gitlab_does() {
        let diff = "@@ -1,4 +1,5 @@\n a\n-b\n+B\n+C\n d\n e\n@@ -20,2 +21,3 @@\n t\n+u\n v\n";
        assert_eq!(
            commentable_lines(diff),
            [ctx(1, 1), del(2, 2), add(3, 2), add(3, 3), ctx(3, 4), ctx(4, 5), ctx(20, 21), add(21, 22), ctx(21, 23)]
        );
        // GitHub's `patch` has no trailing newline, and may end with "\ No newline at end of file".
        assert_eq!(
            commentable_lines("@@ -1 +1,2 @@\n Readme\n+Second line\n\\ No newline at end of file"),
            [ctx(1, 1), add(2, 2)]
        );
    }

    #[test]
    fn a_new_files_lines_come_before_old_line_zero_and_no_diff_has_none() {
        assert_eq!(commentable_lines("@@ -0,0 +1,2 @@\n+x\n+y\n"), [add(0, 1), add(0, 2)]);
        assert_eq!(commentable_lines(""), []);
    }

    #[test]
    fn the_line_code_is_the_paths_sha1_and_both_numbers() {
        // https://docs.gitlab.com/api/discussions/ "Line code": `<SHA>_<old>_<new>`, SHA the SHA1 of the filename.
        assert_eq!(line_code("README.md", &add(2, 2)), "8ec9a00bfd09b3190ac6b22251dbb1aa95a0579d_2_2");
        assert_eq!(line_code("src/app.rs", &del(7, 6)), "a841ae12f0c6bcc9fffab1c77aa87ed0e21a0708_7_6");
    }

    #[tokio::test]
    async fn the_mrs_files_are_worked_out_here_a_type_change_or_a_missing_commit_leaves_it_to_the_forge() {
        use crate::testing::{TestRepo, isolated_git_env};
        let r = TestRepo::new();
        r.write("a.txt", "one\ntwo\nthree\n");
        r.write("old.rs", &(1..=12).map(|n| format!("fn f{n}() {{}}\n")).collect::<String>());
        r.write_bytes("logo.bin", &[0, 1, 0, 2]);
        r.write("link", "a.txt\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-q", "-m", "Base"]);
        let base = r.git(&["rev-parse", "HEAD"]);
        r.write("a.txt", "one\n2\nthree\n");
        r.git(&["mv", "old.rs", "new.rs"]);
        r.write(
            "new.rs",
            &(1..=12).map(|n| format!("fn f{n}() {{}}\n")).collect::<String>().replace("f1()", "first()"),
        );
        r.write_bytes("logo.bin", &[0, 1, 0, 3]);
        r.git(&["add", "-A"]);
        r.git(&["commit", "-q", "-m", "Head"]);
        let head = r.git(&["rev-parse", "HEAD"]);
        let cli = GitCli::new(Arc::new(crate::log::CommandLog::new(10))).with_env(isolated_git_env());
        let files = files_here(&cli, r.path(), &base, &head).await.expect("worked out here");
        let got: Vec<_> = files
            .iter()
            .map(|f| (f.file.path.as_str(), f.file.old_path.as_str(), f.file.lines.len(), f.file.too_large))
            .collect();
        assert_eq!(
            got,
            [("a.txt", "a.txt", 4, false), ("logo.bin", "logo.bin", 0, true), ("new.rs", "old.rs", 5, false)]
        );
        assert!(files_here(&cli, r.path(), &r.made_up_oid('0'), &head).await.is_none(), "a commit that isn't here");
        // A file that became a symlink is two sections of the diff to git.
        #[cfg(unix)]
        {
            std::fs::remove_file(r.path().join("link")).unwrap();
            std::os::unix::fs::symlink("a.txt", r.path().join("link")).unwrap();
            r.git(&["add", "-A"]);
            r.git(&["commit", "-q", "-m", "Link"]);
            let link = r.git(&["rev-parse", "HEAD"]);
            assert!(files_here(&cli, r.path(), &head, &link).await.is_none());
        }
    }

    fn comment(start: Option<ReviewLine>, end: ReviewLine, body: &str) -> NewReviewComment {
        let refs = DiffRefs { base_sha: "b".repeat(40), start_sha: "b".repeat(40), head_sha: "h".repeat(40) };
        NewReviewComment {
            anchor: ReviewAnchor { path: "src/app.rs".into(), old_path: "src/app.rs".into(), start, end },
            body: body.into(),
            refs,
        }
    }

    #[test]
    fn a_comment_needs_text_and_a_range_that_runs_down_the_diff() {
        assert_eq!(check_comment(&comment(None, add(3, 3), "  ")).unwrap_err().message, "Write a comment first");
        assert!(check_comment(&comment(Some(ctx(1, 1)), add(3, 3), "Both?")).is_ok());
        assert!(
            check_comment(&comment(Some(del(2, 2)), add(3, 2), "Swap?")).is_ok(),
            "a removed line, then an added one: down the diff"
        );
        assert_eq!(check_comment(&comment(Some(add(3, 3)), ctx(1, 1), "x")).unwrap_err().message, DOWN_THE_DIFF);
        assert_eq!(check_comment(&comment(Some(add(3, 3)), add(3, 3), "x")).unwrap_err().message, DOWN_THE_DIFF);
        let mut no_head = comment(None, add(3, 3), "x");
        no_head.refs.head_sha.clear();
        assert_eq!(check_comment(&no_head).unwrap_err().message, "Pick a line of the diff first");
    }

    #[test]
    fn one_message_rule_for_the_composer_and_the_pending_review() {
        use ReviewEvent::*;
        let said = |event, body: &str, drafts, kind| {
            check_review_message(&ReviewSubmit { event, body: body.into() }, drafts, kind).err().map(|e| e.message)
        };
        assert_eq!(said(Comment, " ", 0, None).as_deref(), Some("Write a comment first"), "known before the target");
        assert_eq!(said(RequestChanges, "", 0, None), None, "needs the target's kind");
        assert_eq!(said(RequestChanges, "", 0, Some(ForgeKind::GitHub)).as_deref(), Some("Say what to change first"));
        assert_eq!(said(RequestChanges, "", 0, Some(ForgeKind::GitLab)), None, "GitLab's retry of a part-way one");
        assert_eq!(said(Comment, "", 2, Some(ForgeKind::GitHub)), None, "the drafts are the review");
        assert_eq!(said(Comment, "", 2, Some(ForgeKind::Forgejo)), None);
        assert_eq!(
            said(RequestChanges, "", 2, Some(ForgeKind::Forgejo)).as_deref(),
            Some(FORGEJO_CHANGES_MESSAGE),
            "Forgejo wants one even with drafts"
        );
        assert_eq!(said(RequestChanges, "", 0, Some(ForgeKind::Forgejo)).as_deref(), Some(FORGEJO_CHANGES_MESSAGE));
        assert_eq!(said(Approve, "", 0, Some(ForgeKind::GitHub)), None);
        assert_eq!(said(RequestChanges, "Fix it", 0, Some(ForgeKind::GitHub)), None);
    }

    use crate::forge::fake::*;
    use crate::forge::hub::ForgeHub;
    use crate::payload::RemotePayload;
    use crate::redact::Secret;
    use crate::remotes::HostKind;
    use crate::settings::SettingsStore;
    use std::sync::Arc;

    const TOKEN: &str = "glpat-FAKE-test-token";
    const HOST: &str = "gitlab.example.com";

    /// An account on HOST whose GitLab says `version`; origin is `group/project`.
    async fn setup(version: &str) -> (Arc<FakeProvider>, ForgeHub, Arc<SettingsStore>, Vec<RemotePayload>) {
        let mut p = FakeProvider::new(ForgeKind::GitLab, HOST);
        p.version = Some(version.into());
        p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 1));
        let conn = Arc::new(FakeConnector::default());
        let p = conn.add(TOKEN, p);
        let hub = ForgeHub::new(conn, MemTokens::new(TokenStorage::Keyring), Arc::new(|| 1_791_115_200_000));
        let store = SettingsStore::in_memory();
        hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
        let origin = RemotePayload {
            name: "origin".into(),
            host: Some(HOST.into()),
            path: Some("group/project".into()),
            host_kind: HostKind::GitLab,
            main: false,
            account: None,
        };
        (p, hub, store, vec![origin])
    }

    #[tokio::test]
    async fn an_older_gitlab_takes_no_drafts_and_says_to_comment_now() {
        let (p, hub, store, remotes) = setup("16.2.4").await;
        assert!(!hub.review_drafts(&store, &remotes, 12).await.unwrap().can_draft);
        let e = hub.add_draft(&store, &remotes, 12, comment(None, add(2, 2), "Why?")).await.unwrap_err();
        assert_eq!(e.message, OLD_GITLAB_DRAFTS);
        assert!(!p.calls().iter().any(|c| c.starts_with("add_draft")), "never asked");
        hub.comment_now(&store, &remotes, 12, comment(None, add(2, 2), "Why?")).await.unwrap();
        let (_, hub, store, remotes) = setup("16.3.0-ee").await;
        assert!(hub.review_drafts(&store, &remotes, 12).await.unwrap().can_draft);
    }

    #[tokio::test]
    async fn submitting_needs_a_message_only_without_drafts_and_counts_them() {
        let (p, hub, store, remotes) = setup("18.9.1-ee").await;
        let review = |event, body: &str| ReviewSubmit { event, body: body.into() };
        assert_eq!(
            hub.submit_review(&store, &remotes, 12, review(ReviewEvent::Comment, "")).await.unwrap_err().message,
            "Write a comment first"
        );
        // GitLab: the retry of a part-way request changes whose summary went in.
        hub.submit_review(&store, &remotes, 12, review(ReviewEvent::RequestChanges, " ")).await.unwrap();
        assert!(p.calls().iter().any(|c| c.starts_with("submit_review 12 RequestChanges")), "{:?}", p.calls());
        hub.add_draft(&store, &remotes, 12, comment(Some(ctx(1, 1)), add(2, 2), "Both?")).await.unwrap();
        let out = hub.submit_review(&store, &remotes, 12, review(ReviewEvent::Comment, "")).await.unwrap();
        assert_eq!(
            out,
            SubmitOutcome { published: 1, event_error: None, body_posted: false, event_sent: false, fallback: false }
        );
        assert!(p.calls().iter().any(|c| c == "submit_review 12 Comment "), "{:?}", p.calls());
        assert!(hub.review_drafts(&store, &remotes, 12).await.unwrap().drafts.is_empty());
    }

    #[tokio::test]
    async fn empty_text_and_backwards_ranges_are_refused_before_the_forge_is_asked() {
        let (p, hub, store, remotes) = setup("18.9.1-ee").await;
        assert_eq!(
            hub.edit_draft(&store, &remotes, 12, "1".into(), " ".into()).await.unwrap_err().message,
            "A comment can't be empty: delete it instead"
        );
        assert_eq!(
            hub.add_draft(&store, &remotes, 12, comment(Some(add(3, 3)), ctx(1, 1), "x")).await.unwrap_err().message,
            DOWN_THE_DIFF
        );
        assert_eq!(
            hub.comment_now(&store, &remotes, 12, comment(None, add(2, 2), "")).await.unwrap_err().message,
            "Write a comment first"
        );
        assert!(
            !p.calls()
                .iter()
                .any(|c| c.starts_with("add_draft") || c.starts_with("edit_draft") || c.starts_with("comment_now")),
            "{:?}",
            p.calls()
        );
        assert_eq!(hub.discard_review(&store, &remotes, 12).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn the_fakes_draft_keeps_its_ranges_start_on_each_side() {
        let (_, hub, store, remotes) = setup("18.9.1-ee").await;
        let d = hub.add_draft(&store, &remotes, 12, comment(Some(del(2, 2)), add(3, 3), "Swap?")).await.unwrap();
        let p = d.position.unwrap();
        assert_eq!(
            (p.start_line, p.start_old_line, p.line, p.old_line),
            (None, Some(2), Some(3), None),
            "a removed start is on the old side"
        );
        let d = hub.add_draft(&store, &remotes, 12, comment(Some(ctx(1, 1)), add(3, 3), "Both?")).await.unwrap();
        assert_eq!(d.position.unwrap().start_line, Some(1));
        let d = hub.add_draft(&store, &remotes, 12, comment(None, add(3, 3), "One")).await.unwrap();
        assert_eq!(d.position.map(|p| (p.start_line, p.start_old_line)), Some((None, None)));
    }

    #[tokio::test]
    async fn the_fakes_edit_changes_the_kept_draft() {
        let (_, hub, store, remotes) = setup("18.9.1-ee").await;
        let d = hub.add_draft(&store, &remotes, 12, comment(None, add(2, 2), "Why?")).await.unwrap();
        let edited = hub.edit_draft(&store, &remotes, 12, d.id.clone(), "Why not?".into()).await.unwrap();
        assert_eq!(
            (edited.body.as_str(), edited.position),
            ("Why not?", None),
            "the answer has no position: the caller keeps its own"
        );
        let kept = hub.review_drafts(&store, &remotes, 12).await.unwrap().drafts;
        assert_eq!((kept.len(), kept[0].body.as_str(), kept[0].position.is_some()), (1, "Why not?", true));
        assert_eq!(
            hub.edit_draft(&store, &remotes, 12, "draft-9".into(), "x".into()).await.unwrap_err().kind,
            GbErrorKind::NotFound
        );
    }
}

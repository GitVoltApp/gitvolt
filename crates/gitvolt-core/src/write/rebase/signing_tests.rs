use super::last_command;
use crate::api::Request;
use crate::error::GbErrorKind;
use crate::events::AppEvent;
use crate::testing::{TestRepo, fixtures};
use crate::write::irebase::run::tests::{picks, set, stay};
use crate::write::test_support::{api, appears, call, open, wt};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Reads the payload, notes `GPG_TTY`, and prints a status line and a signature as gpg does.
const SIGNS: &str = "cat >/dev/null; echo \"$GPG_TTY\" > \"$(dirname \"$0\")/tty\"; printf '\\n[GNUPG:] SIG_CREATED D 1 8 00 1 X\\n' >&2; printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nZmFrZQ==\\n-----END PGP SIGNATURE-----\\n'";
const FAILS: &str = "cat >/dev/null; echo 'gpg: signing failed: No pinentry' >&2; exit 2";
/// Hangs, once it has said so (`blocked` beside it): a test cancels only once git is waiting on it.
const BLOCKS: &str = "touch \"$(dirname \"$0\")/blocked\"; exec sleep 600";

struct Signer {
    dir: tempfile::TempDir,
}

impl Signer {
    /// `commit.gpgsign=true` with a stand-in `gpg.program` in `r`'s own config.
    fn on(r: &TestRepo, body: &str) -> Self {
        let s = Self { dir: tempfile::tempdir().unwrap() };
        r.git(&["config", "commit.gpgsign", "true"]);
        r.git(&["config", "gpg.format", "openpgp"]);
        s.set(r, body);
        s
    }

    fn set(&self, r: &TestRepo, body: &str) {
        let p = self.dir.path().join(format!("gpg-{}", body.len()));
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        crate::platform::fs::set_mode(&p, 0o755).unwrap();
        r.git(&["config", "gpg.program", p.to_str().unwrap()]);
    }

    /// Once a [`BLOCKS`] signer hangs: by then git has done everything before the signature
    /// (a loaded machine can take longer than any fixed wait to get there).
    async fn blocked(&self) {
        appears(&self.dir.path().join("blocked")).await;
    }

    fn tty(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("tty")).unwrap_or_default().trim().to_string()
    }
}

async fn plain_rebase(api: &crate::api::Api, id: u32, r: &TestRepo) -> Value {
    call(
        api,
        "integrate",
        json!({ "repo": id, "worktree": wt(r.path()), "kind": "rebase", "target": "main", "updateRefs": true }),
    )
    .await
    .unwrap()
}

/// GitVolt's interactive rebase of the stack, its middle commit an Edit row.
async fn edit_rebase(api: &crate::api::Api, id: u32, r: &TestRepo) -> Value {
    let p =
        call(api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main" }))
            .await
            .unwrap();
    let mut rows = picks(&p);
    set(&p, &mut rows, "Work on feature/b", "edit", None);
    call(api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main", "expect": p["expect"], "rows": rows, "chips": stay(&p) })).await.unwrap()
}

async fn cont(api: &crate::api::Api, id: u32, dir: &Path) -> Result<Value, crate::error::GbError> {
    call(api, "rebaseControl", json!({ "repo": id, "worktree": wt(dir), "action": "continue" })).await
}

fn rebasing(r: &TestRepo) -> bool {
    matches!(crate::in_progress::read(r.path()).unwrap(), Some(crate::in_progress::InProgress::Rebase { .. }))
}

fn subjects(r: &TestRepo) -> String {
    r.git(&["log", "--format=%s", "-4", "feature/c"])
}

/// git 2.56+ doesn't reschedule a pick whose commit failed: it stops as at a conflict
/// (`stopped-sha`, the message kept), so there's no failed pick for GitVolt to retry, and
/// git's own Continue commits what's staged.
async fn stops_as_at_a_conflict(api: &crate::api::Api) -> bool {
    api.git_version().await.unwrap() >= (2, 56, 0)
}

const MOVED: &str = "Work on feature/c\nWork on feature/b\nWork on feature/a\nMain moves";

/// The playground's case: a signer that fails stops the rebase at its first commit. The stop
/// says why (git's message, gpg's reason), Continue with the signer still failing says it
/// again and stays paused, and with signing turned off at the stop, Continue finishes (git
/// kept the rebase's `-S`, and its rescheduled pick left its result staged).
#[tokio::test]
async fn a_failing_signer_stops_with_its_reason_and_continue_goes_on_once_signing_is_off() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let _signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let out = &plain_rebase(&api, id, &r).await["outcome"];
    assert_eq!((&out["status"], &out["files"]), (&json!("stopped"), &json!(0)), "{out}");
    let why = "The rebase stopped: gpg failed to sign the data: gpg: signing failed: No pinentry";
    assert_eq!(out["warning"], why);
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert_eq!(
        (&out["status"], &out["warning"]),
        (&json!("stopped"), &json!(why)),
        "still failing: said again, still paused"
    );
    assert!(rebasing(&r));
    r.git(&["config", "commit.gpgsign", "false"]);
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert!(!rebasing(&r));
    assert_eq!(subjects(&r), MOVED);
    assert_eq!(r.git(&["log", "-1", "--format=%B", "feature/a"]), "Work on feature/a", "git's own message");
    assert!(!r.git(&["cat-file", "commit", "feature/c"]).contains("gpgsig"), "unsigned, as the config now says");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// The Edit-row case: the signer fails at the first pick; fixed, Continue picks it again,
/// signed, stops at the Edit row, and Continue there finishes. Every write's signer saw
/// `GPG_TTY=/dev/null` (no TTY pinentry can wait on a terminal).
#[tokio::test]
async fn an_edit_rebase_whose_signer_failed_resumes_signed_once_it_works() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let out = &edit_rebase(&api, id, &r).await["outcome"];
    assert!(out["warning"].as_str().is_some_and(|w| w.contains("signing failed: No pinentry")), "{out}");
    signer.set(&r, SIGNS);
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert_eq!(out["status"], "stopped", "{out}");
    assert!(out.get("warning").is_none(), "the Edit stop is a plain stop: {out}");
    // "about to commit": HEAD on the commit's parent, its change staged.
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Work on feature/a");
    assert!(!r.git(&["diff", "--cached", "--name-only"]).is_empty());
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert_eq!(subjects(&r), MOVED);
    for b in ["feature/a", "feature/b", "feature/c"] {
        assert!(r.git(&["cat-file", "commit", b]).contains("gpgsig"), "{b} is signed");
    }
    assert_eq!(signer.tty(), "/dev/null");
}

/// A signer that never returns at an Edit stop's Continue: the write is cancellable, the
/// cancel leaves the rebase paused where it was, and a later Continue (signer working) finishes.
#[tokio::test]
async fn a_hung_signer_at_continue_cancels_to_the_same_pause() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let signer = Signer::on(&r, SIGNS);
    let api = Arc::new(api(data.path()));
    let id = open(&api, &r).await;
    assert_eq!(edit_rebase(&api, id, &r).await["outcome"]["status"], "stopped");
    signer.set(&r, BLOCKS);
    let mut rx = api.subscribe();
    let (a2, p) = (api.clone(), r.path().to_path_buf());
    let run = tokio::spawn(async move { cont(&a2, id, &p).await });
    let op = loop {
        if let Ok(AppEvent::OpStarted { op, .. }) = rx.recv().await {
            break op;
        }
    };
    signer.blocked().await;
    assert!(!run.is_finished(), "the signer holds it");
    api.dispatch(Request::CancelOp { op }).await.unwrap();
    let e = tokio::time::timeout(Duration::from_secs(10), run).await.expect("a cancel ends it").unwrap().unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Cancelled);
    assert!(rebasing(&r), "still paused");
    let state = call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert!(!state["paused"].is_null(), "the pause stands: {state}");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "HEAD"]), "Work on feature/b", "at the stop, or the pick after it");
    signer.set(&r, SIGNS);
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert_eq!(subjects(&r), MOVED);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// Staged changes of the user's own at a failed commit's stop aren't thrown away for a retry:
/// git's refusal says so, and the rebase stays paused.
#[tokio::test]
async fn the_users_own_staged_changes_are_never_reset_for_a_retry() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let _signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    plain_rebase(&api, id, &r).await;
    r.write("mine.txt", "mine\n");
    r.git(&["add", "mine.txt"]);
    r.git(&["config", "commit.gpgsign", "false"]);
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    if stops_as_at_a_conflict(&api).await {
        // git's own stop: its Continue commits them with the pick's result, as at a conflict.
        assert_eq!(out["status"], "done", "{out}");
        assert_eq!(subjects(&r), MOVED);
        assert!(r.git(&["show", "--name-only", "--format=", "feature/c~2"]).lines().any(|l| l == "mine.txt"));
        assert_eq!(std::fs::read_to_string(r.path().join("mine.txt")).unwrap(), "mine\n");
        return;
    }
    assert_eq!(out["status"], "stopped", "{out}");
    assert!(out["warning"].as_str().is_some_and(|w| w.contains("staged changes")), "{out}");
    assert!(rebasing(&r));
    assert_eq!(std::fs::read_to_string(r.path().join("mine.txt")).unwrap(), "mine\n");
    assert!(r.git(&["diff", "--cached", "--name-only"]).contains("mine.txt"));
    // Skip refuses too, in plain words, and keeps them.
    let e = call(&api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": "skip" }))
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "Skip would also throw away changes you staged yourself. Unstage them first")
    );
    assert!(rebasing(&r));
    assert!(r.git(&["diff", "--cached", "--name-only"]).contains("mine.txt"));
}

async fn cont_with(api: &crate::api::Api, id: u32, dir: &Path, message: &str) -> Value {
    call(api, "rebaseControl", json!({ "repo": id, "worktree": wt(dir), "action": "continue", "message": message }))
        .await
        .unwrap()
}

/// A message typed at a failed commit's stop reaches that commit
/// (picked again, then amended at a stop of its own), and the rest of the rebase goes on.
/// Typed while the signer still fails, the pick keeps its own command (no stray Edit stop).
#[tokio::test]
async fn a_message_typed_at_a_failed_commits_stop_reaches_the_commit() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let _signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    plain_rebase(&api, id, &r).await;
    let todo = || std::fs::read_to_string(r.path().join(".git/rebase-merge/git-rebase-todo")).unwrap();
    let out = &cont_with(&api, id, r.path(), "Work on feature/a, typed\n\nWith a body.").await["outcome"];
    assert_eq!(out["status"], "stopped", "{out}");
    if stops_as_at_a_conflict(&api).await {
        // git's own stop, its pick in `done`: nothing was put back.
        let done = state(&r, "done");
        assert!(
            !format!("{}{done}", todo()).lines().any(|l| l.starts_with("edit ")),
            "no stray edit: {}{done}",
            todo()
        );
        assert!(last_command(&done).is_some_and(|l| l.starts_with("pick ")), "{done}");
    } else {
        assert!(todo().starts_with("pick "), "still a pick: {}", todo());
    }
    r.git(&["config", "commit.gpgsign", "false"]);
    let out = &cont_with(&api, id, r.path(), "Work on feature/a, typed\n\nWith a body.").await["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert!(!rebasing(&r));
    assert_eq!(subjects(&r), "Work on feature/c\nWork on feature/b\nWork on feature/a, typed\nMain moves");
    assert_eq!(r.git(&["log", "-1", "--format=%B", "feature/c~2"]), "Work on feature/a, typed\n\nWith a body.");
    assert_eq!(r.git(&["log", "-1", "--format=%an", "feature/c~2"]), "Ada Lovelace", "the commit's own author");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// Skip at a failed commit's stop skips that commit (git's own
/// `--skip` would pick it again), its staged result gone; the rest goes on.
#[tokio::test]
async fn skip_at_a_failed_commits_stop_skips_it() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let _signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    plain_rebase(&api, id, &r).await;
    r.git(&["config", "commit.gpgsign", "false"]);
    let out = &call(&api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": "skip" }))
        .await
        .unwrap()["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert!(!rebasing(&r));
    assert_eq!(r.git(&["log", "--format=%s", "-3", "feature/c"]), "Work on feature/c\nWork on feature/b\nMain moves");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

fn state(r: &TestRepo, name: &str) -> String {
    std::fs::read_to_string(r.path().join(".git/rebase-merge").join(name)).unwrap_or_default()
}

/// Signs its first `n` calls, then runs `then` (a stand-in for a cached passphrase expiring).
fn signs_then(n: u32, then: &str) -> String {
    format!(
        "c=\"$(dirname \"$0\")/calls\"; k=$(cat \"$c\" 2>/dev/null || echo 0); echo $((k+1)) > \"$c\"; if [ \"$k\" -ge {n} ]; then {then}; fi; {SIGNS}"
    )
}

/// Runs `send` and cancels its op once `signer` hangs; the write's error.
async fn cancelled(
    api: &Arc<crate::api::Api>,
    signer: &Signer,
    send: impl std::future::Future<Output = Result<Value, crate::error::GbError>> + Send + 'static,
) -> crate::error::GbError {
    let mut rx = api.subscribe();
    let run = tokio::spawn(send);
    let op = loop {
        if let Ok(AppEvent::OpStarted { op, .. }) = rx.recv().await {
            break op;
        }
    };
    signer.blocked().await;
    assert!(!run.is_finished(), "the signer holds it");
    api.dispatch(Request::CancelOp { op }).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), run).await.expect("a cancel ends it").unwrap().unwrap_err()
}

/// Item 1: a rebase started in a terminal is git's alone: its failed pick is never reset or
/// re-picked by GitVolt (git's own refusal shows, the index untouched).
#[tokio::test]
async fn a_terminal_rebases_failed_pick_is_left_to_git() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let _signer = Signer::on(&r, FAILS);
    assert!(r.try_git(&["-c", "commit.gpgsign=true", "rebase", "main"]).is_err());
    let staged = r.git(&["diff", "--cached", "--name-only"]);
    assert!(!staged.is_empty());
    r.git(&["config", "commit.gpgsign", "false"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let (todo, done) = (state(&r, "git-rebase-todo"), state(&r, "done"));
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert_eq!(out["status"], "stopped", "{out}");
    // git 2.56+: its Continue commits the staged result itself, still with the rebase's `-S`.
    let gits = if stops_as_at_a_conflict(&api).await { "gpg failed to sign" } else { "staged changes" };
    assert!(out["warning"].as_str().is_some_and(|w| w.contains(gits)), "{out}");
    assert_eq!((state(&r, "git-rebase-todo"), state(&r, "done")), (todo, done));
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), staged);
}

/// Item 1: at a `break` (no commit failed there), Skip skips nothing: git's own skip, and
/// every commit lands.
#[tokio::test]
async fn a_break_stop_then_skip_skips_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    assert_eq!(edit_rebase(&api, id, &r).await["outcome"]["status"], "stopped");
    let todo = r.path().join(".git/rebase-merge/git-rebase-todo");
    std::fs::write(&todo, format!("break\n{}", std::fs::read_to_string(&todo).unwrap())).unwrap();
    // GitVolt's Continue at its Edit stop (git's own would refuse the staged change).
    assert_eq!(cont(&api, id, r.path()).await.unwrap()["outcome"]["status"], "stopped");
    assert_eq!(last_command(&state(&r, "done")), Some("break"));
    let out = &call(&api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": "skip" }))
        .await
        .unwrap()["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert_eq!(subjects(&r), MOVED, "nothing skipped");
}

/// Item 2: two commits by one author in the same second. A Continue cancelled while the
/// second one was being committed isn't taken for done (HEAD's tree isn't its pick's): the
/// next Continue picks it again, nothing dropped.
#[tokio::test]
async fn a_cancelled_pick_after_a_same_second_commit_of_the_same_author_isnt_dropped() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.commit("Base");
    r.switch_new("topic");
    for f in ["f1", "f2"] {
        r.write(&format!("{f}.txt"), "x\n");
        r.git(&["add", &format!("{f}.txt")]);
        r.git(&["commit", "-q", "--date=@1700000000 +0000", "-m", f]);
    }
    r.switch("main");
    r.write("main.txt", "main\n");
    r.git(&["add", "main.txt"]);
    r.git(&["commit", "-q", "-m", "Main moves"]);
    r.switch("topic");
    let signer = Signer::on(&r, &signs_then(1, BLOCKS));
    let api = Arc::new(api(data.path()));
    let id = open(&api, &r).await;
    let p =
        call(&api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "topic", "base": "main" }))
            .await
            .unwrap();
    let mut rows = picks(&p);
    set(&p, &mut rows, "f1", "edit", None);
    let out = call(&api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "topic", "base": "main", "expect": p["expect"], "rows": rows, "chips": stay(&p) })).await.unwrap();
    assert_eq!(out["outcome"]["status"], "stopped", "{out}");
    let (a2, dir) = (api.clone(), r.path().to_path_buf());
    assert_eq!(cancelled(&api, &signer, async move { cont(&a2, id, &dir).await }).await.kind, GbErrorKind::Cancelled);
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "f1");
    assert_eq!(
        r.git(&["log", "-1", "--format=%an %ad", "HEAD"]),
        r.git(&["log", "-1", "--format=%an %ad", "topic"]),
        "the same author ident"
    );
    signer.set(&r, SIGNS);
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert_eq!(r.git(&["log", "--format=%s", "-3", "topic"]), "f2\nf1\nMain moves");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// Item 3: unstaging comes first; when git refuses it (a file changed both staged and
/// unstaged), nothing changes, and the error says what to do.
#[tokio::test]
async fn a_refused_unstage_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let _signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    plain_rebase(&api, id, &r).await;
    let staged = r.git(&["diff", "--cached", "--name-only"]);
    r.write(&staged, "mine too\n");
    r.git(&["config", "commit.gpgsign", "false"]);
    let (todo, done) = (state(&r, "git-rebase-todo"), state(&r, "done"));
    if stops_as_at_a_conflict(&api).await {
        // git's own stop: nothing to unstage, and git's Continue refuses the unstaged change.
        let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
        assert_eq!(out["status"], "stopped", "{out}");
        assert!(out["warning"].as_str().is_some_and(|w| w.contains("unstaged changes")), "{out}");
    } else {
        let e = cont(&api, id, r.path()).await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::InvalidInput);
        assert!(
            e.message.starts_with("The failed commit's changes couldn't be unstaged")
                && e.message.ends_with("Stage or discard your own changes to those files first"),
            "{}",
            e.message
        );
    }
    assert_eq!((state(&r, "git-rebase-todo"), state(&r, "done")), (todo, done));
    assert!(r.path().join(".git/rebase-merge/author-script").exists());
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), staged);
    assert_eq!(std::fs::read_to_string(r.path().join(&staged)).unwrap(), "mine too\n");
}

/// Item 4: a sequencer file is replaced whole (temporary file, then rename), nothing left over.
#[test]
fn sequencer_files_are_written_whole() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("git-rebase-todo");
    std::fs::write(&path, "pick a\n").unwrap();
    super::write_state(&path, "pick b\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "pick b\n");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temporary file left");
}

/// Item 5: a Continue with a typed message that's cancelled while git re-picks leaves no
/// `edit` behind; the next one applies the message and finishes.
#[tokio::test]
async fn a_cancelled_retagged_continue_puts_the_pick_back() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let signer = Signer::on(&r, FAILS);
    let api = Arc::new(api(data.path()));
    let id = open(&api, &r).await;
    plain_rebase(&api, id, &r).await;
    signer.set(&r, BLOCKS);
    let (a2, dir) = (api.clone(), r.path().to_path_buf());
    let send = async move {
        call(
            &a2,
            "rebaseControl",
            json!({ "repo": id, "worktree": wt(&dir), "action": "continue", "message": "Typed" }),
        )
        .await
    };
    assert_eq!(cancelled(&api, &signer, send).await.kind, GbErrorKind::Cancelled);
    assert!(rebasing(&r));
    let both = format!("{}{}", state(&r, "git-rebase-todo"), state(&r, "done"));
    assert!(!both.lines().any(|l| l.starts_with("edit ")), "no stray edit: {both}");
    signer.set(&r, SIGNS);
    let out = &cont_with(&api, id, r.path(), "Typed").await["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert_eq!(subjects(&r), "Work on feature/c\nWork on feature/b\nTyped\nMain moves");
}

/// Item 5: the re-pick signs, the typed message's amend doesn't: the stop stays (no stray
/// `edit` line), says so, and a Continue with the message applies it then.
#[tokio::test]
async fn a_failed_amend_of_the_typed_message_keeps_the_stop_and_retries() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    plain_rebase(&api, id, &r).await;
    signer.set(&r, &signs_then(1, FAILS));
    let out = &cont_with(&api, id, r.path(), "Typed").await["outcome"];
    assert_eq!(out["status"], "stopped", "{out}");
    if stops_as_at_a_conflict(&api).await {
        // No re-pick to amend: git's Continue commits with the typed message (the one
        // signature), and the next pick's commit fails.
        assert!(
            out["warning"].as_str().is_some_and(|w| w.starts_with("The rebase stopped: gpg failed to sign the data")),
            "{out}"
        );
        assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Typed");
        signer.set(&r, SIGNS);
        let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
        assert_eq!(out["status"], "done", "{out}");
        assert_eq!(subjects(&r), "Work on feature/c\nWork on feature/b\nTyped\nMain moves");
        return;
    }
    assert!(
        out["warning"]
            .as_str()
            .is_some_and(|w| w.starts_with("The typed message wasn't applied: gpg failed to sign the data")),
        "{out}"
    );
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Work on feature/a", "picked, its own message");
    assert!(last_command(&state(&r, "done")).is_some_and(|l| l.starts_with("pick ")), "{}", state(&r, "done"));
    signer.set(&r, SIGNS);
    let out = &cont_with(&api, id, r.path(), "Typed").await["outcome"];
    assert_eq!(out["status"], "done", "{out}");
    assert_eq!(subjects(&r), "Work on feature/c\nWork on feature/b\nTyped\nMain moves");
}

/// Item 6: only an explicit `commit.gpgsign=false` drops the rebase's `-S`: unset (an include
/// that doesn't match the detached HEAD reads the same) keeps signing.
#[tokio::test]
async fn an_unset_gpgsign_keeps_the_rebases_signing() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    let _signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    plain_rebase(&api, id, &r).await;
    r.git(&["config", "--unset", "commit.gpgsign"]);
    let out = &cont(&api, id, r.path()).await.unwrap()["outcome"];
    assert!(out["warning"].as_str().is_some_and(|w| w.contains("gpg failed to sign")), "still signing: {out}");
    assert_eq!(state(&r, "gpg_sign_opt").trim(), "-S");
}

/// Items 1 and 8: a `reword` line (and a `pick`) goes back as `edit` for a typed message;
/// fixups and squashes don't.
#[test]
fn a_typed_message_retags_pick_edit_and_reword_lines() {
    assert_eq!(super::as_edit("pick abc1234 # A").as_deref(), Some("edit abc1234 # A"));
    assert_eq!(super::as_edit("reword abc1234 # A").as_deref(), Some("edit abc1234 # A"));
    assert_eq!(super::as_edit("edit abc1234 # A").as_deref(), Some("edit abc1234 # A"));
    assert_eq!(super::as_edit("fixup abc1234 # A"), None);
    assert!(super::same_commit("abc1234", "abc1234ffff") && !super::same_commit("abc", "abc1234"));
}

/// A plain commit (and an amend) whose signer fails names gpg's reason.
#[tokio::test]
async fn a_commit_whose_signer_fails_says_why() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.commit("base");
    let _signer = Signer::on(&r, FAILS);
    let api = api(data.path());
    let id = open(&api, &r).await;
    r.write("x.txt", "x\n");
    r.git(&["add", "x.txt"]);
    for amend in [false, true] {
        let e = call(&api, "commit", json!({ "repo": id, "worktree": wt(r.path()), "summary": "x", "description": "", "amend": amend, "stageAll": false, "expect": {} })).await.unwrap_err();
        assert_eq!(e.message, "gpg failed to sign the data: gpg: signing failed: No pinentry", "amend {amend}");
    }
    assert_eq!(r.git(&["log", "--format=%s"]), "base");
}

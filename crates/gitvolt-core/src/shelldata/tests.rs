use super::*;
use crate::log::CommandLog;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use std::sync::Arc;

fn cli() -> GitCli {
    GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env())
}

fn open(r: &TestRepo) -> (gix::ThreadSafeRepository, std::path::PathBuf) {
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let workdir = repo.work_dir().unwrap().to_path_buf();
    (repo, workdir)
}

/// The in-process rows are `git for-each-ref`'s.
async fn assert_ref_parity(r: &TestRepo) {
    let git = ref_rows_cli(&cli(), r.path()).await.unwrap();
    let ours = ref_rows(&gix::open(r.path()).unwrap()).unwrap();
    for (a, b) in ours.iter().zip(&git) {
        assert_eq!(a, b);
    }
    assert_eq!(
        ours.len(),
        git.len(),
        "{:?}\nvs\n{:?}",
        ours.iter().map(|r| &r.full).collect::<Vec<_>>(),
        git.iter().map(|r| &r.full).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn ref_rows_match_for_each_ref_on_the_fixtures() {
    for build in [fixtures::basic, fixtures::sync, fixtures::worktrees, fixtures::stack] {
        let r = TestRepo::new();
        build(&r);
        let _ = r.try_git(&["fetch", "-q", "origin"]);
        assert_ref_parity(&r).await;
    }
}

/// Upstreams of every kind (none, gone, a local `.` one, a merge ref no refspec maps, a remote
/// with no fetch refspec, a negative refspec, a differently named one, two merge values),
/// ahead/behind across merges, annotated, nested and lightweight tags, a tag of a tree,
/// symrefs, and messages whose subject spans lines, has CRLFs or starts with blank lines.
#[tokio::test]
async fn ref_rows_match_for_each_ref_on_every_kind_of_ref() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.git(&["fetch", "-q", "origin"]);
    // Ahead/behind across merges: a branch that merged main and its upstream, both moved on.
    r.git(&["switch", "-q", "-c", "merged", "origin/dev"]);
    r.git(&["branch", "-q", "--set-upstream-to", "origin/main"]);
    r.git(&["merge", "-q", "--no-edit", "--no-ff", "main"]);
    r.commit("after the merge");
    r.git(&["switch", "-q", "main"]);
    r.git(&["branch", "-q", "no-upstream"]);
    r.git(&["branch", "-q", "gone-up"]);
    r.git(&["config", "branch.gone-up.remote", "origin"]);
    r.git(&["config", "branch.gone-up.merge", "refs/heads/deleted-long-ago"]);
    r.git(&["branch", "-q", "--track", "local-up", "dev"]);
    r.git(&["branch", "-q", "unmapped"]);
    r.git(&["config", "branch.unmapped.remote", "origin"]);
    r.git(&["config", "branch.unmapped.merge", "main"]);
    r.git(&["remote", "add", "nofetch", "/nowhere"]);
    r.git(&["config", "--unset-all", "remote.nofetch.fetch"]);
    r.git(&["branch", "-q", "via-nofetch"]);
    r.git(&["config", "branch.via-nofetch.remote", "nofetch"]);
    r.git(&["config", "branch.via-nofetch.merge", "refs/heads/main"]);
    r.git(&["config", "--add", "remote.origin.fetch", "^refs/heads/secret"]);
    r.git(&["branch", "-q", "secret"]);
    r.git(&["config", "branch.secret.remote", "origin"]);
    r.git(&["config", "branch.secret.merge", "refs/heads/secret"]);
    r.git(&["branch", "-q", "renamed.with.dots"]);
    r.git(&["config", "branch.renamed.with.dots.remote", "origin"]);
    r.git(&["config", "branch.renamed.with.dots.merge", "refs/heads/dev"]);
    r.git(&["branch", "-q", "two-merges"]);
    r.git(&["config", "branch.two-merges.remote", "origin"]);
    r.git(&["config", "--add", "branch.two-merges.merge", "refs/heads/dev"]);
    r.git(&["config", "--add", "branch.two-merges.merge", "refs/heads/main"]);
    // Messages.
    r.write("m.txt", "1\n");
    r.git(&["add", "m.txt"]);
    r.git(&["commit", "-q", "--cleanup=verbatim", "-m", "\n\nFirst line\nsecond line\r\nthird\n\nbody"]);
    r.git(&["branch", "-q", "odd-message"]);
    r.write("m.txt", "2\n");
    r.git(&["add", "m.txt"]);
    r.git(&["commit", "-q", "--cleanup=verbatim", "-m", "CRLF subject\r\n\r\nbody\r\n"]);
    r.git(&["branch", "-q", "crlf-message"]);
    // Tags.
    r.git(&["tag", "light", "dev"]);
    r.git(&["tag", "-a", "-m", "Annotated\nover two lines\n\nand a body", "annotated", "dev"]);
    r.git(&["tag", "-a", "-m", "", "empty-annotation", "dev"]);
    r.git(&["tag", "-a", "-m", "A tag of a tag", "nested", "annotated"]);
    let tree = r.git(&["rev-parse", "main^{tree}"]);
    r.git(&["tag", "tree-tag", tree.trim()]);
    // Symrefs.
    r.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
    r.git(&["pack-refs", "--all"]);
    r.git(&["branch", "-q", "loose-after-pack"]);
    assert_ref_parity(&r).await;
}

/// A measurement, not a check (`cargo test -p gitvolt-core large_repo_refresh_reads --
/// --ignored --nocapture`): the refresh's reads on a repository with 1000 commits, 400
/// tracked branches, 400 tags and 8 linked worktrees, git's against in-process.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn large_repo_refresh_reads() {
    use std::io::Write;
    let r = TestRepo::new();
    fixtures::sync(&r);
    for i in 0..1000 {
        r.git(&["commit", "-q", "--allow-empty", "-m", &format!("commit {i}")]);
    }
    let ids: Vec<String> = r.git(&["rev-list", "main"]).lines().map(str::to_string).collect();
    let mut refs = String::new();
    let mut config = String::new();
    for i in 0..400 {
        refs.push_str(&format!(
            "create refs/heads/b{i} {}\ncreate refs/remotes/origin/b{i} {}\n",
            ids[i % 900],
            ids[(i * 7) % 900]
        ));
        refs.push_str(&format!("create refs/tags/light{i} {}\n", ids[(i * 3) % 900]));
        config.push_str(&format!("[branch \"b{i}\"]\n\tremote = origin\n\tmerge = refs/heads/b{i}\n"));
    }
    let mut child = std::process::Command::new("git")
        .current_dir(r.path())
        .args(["update-ref", "--stdin"])
        .envs(isolated_git_env())
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(refs.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    std::fs::OpenOptions::new()
        .append(true)
        .open(r.path().join(".git/config"))
        .unwrap()
        .write_all(config.as_bytes())
        .unwrap();
    for i in 0..8 {
        r.git(&["worktree", "add", "-q", "--detach", r.root().join(format!("wt{i}")).to_str().unwrap(), &ids[i * 10]]);
    }
    let time = |label: &str, f: &mut dyn FnMut()| {
        let mut runs: Vec<std::time::Duration> = (0..7)
            .map(|_| {
                let t = std::time::Instant::now();
                f();
                t.elapsed()
            })
            .collect();
        let first = runs[0];
        runs.sort();
        println!("{label}: first {first:?}, median {:?} (min {:?})", runs[3], runs[0]);
    };
    let rt = tokio::runtime::Handle::current();
    let path = r.path().to_path_buf();
    let cli = cli();
    tokio::task::block_in_place(|| {
        time("for-each-ref (git)", &mut || {
            rt.block_on(ref_rows_cli(&cli, &path)).unwrap();
        });
        time("ref rows (gix)", &mut || {
            ref_rows(&gix::open(&path).unwrap()).unwrap();
        });
        time("worktree list (git)", &mut || {
            rt.block_on(crate::worktree::list_worktrees_cli(&cli, &path)).unwrap();
        });
        time("worktree list (gix)", &mut || {
            rt.block_on(crate::worktree::list_worktrees(&path)).unwrap();
        });
        let (repo, workdir) = open(&r);
        time("sidebar (in process)", &mut || {
            rt.block_on(sidebar(&repo, &workdir, &Default::default())).unwrap();
        });
    });
}

#[test]
fn parses_upstream_track() {
    assert_eq!(parse_track(""), (0, 0, false));
    assert_eq!(parse_track("ahead 10, behind 58"), (10, 58, false));
    assert_eq!(parse_track("behind 2"), (0, 2, false));
    assert_eq!(parse_track("gone"), (0, 0, true));
}

/// The push target's behind count: the upstream's own count when the target is the upstream,
/// and counted in process (no git spawned) when a push remote makes it triangular.
#[tokio::test]
async fn push_behind_matches_git_for_tracked_and_triangular_branches() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.push_from_clone("dev", "late.txt", "late\n", "Pushed meanwhile");
    r.push_from_clone("main", "late2.txt", "late\n", "Pushed meanwhile 2");
    r.git(&["fetch", "-q", "origin"]);
    let want = |b: &str| r.git(&["rev-list", "--count", &format!("{b}..origin/{b}")]).parse::<u32>().unwrap();
    let (repo, workdir) = open(&r);
    let s = sidebar(&repo, &workdir, &Default::default()).await.unwrap();
    let dev = s.locals.iter().find(|b| b.name == "dev").unwrap();
    assert_eq!(
        (dev.push_target.as_deref(), dev.push_behind, dev.behind),
        (Some("origin/dev"), Some(want("dev")), want("dev"))
    );
    assert!(want("dev") > 0);
    // main's upstream becomes origin/dev while its push target stays origin/main.
    r.git(&["config", "branch.main.merge", "refs/heads/dev"]);
    r.git(&["config", "branch.main.pushRemote", "origin"]);
    let (repo, workdir) = open(&r);
    let s = sidebar(&repo, &workdir, &Default::default()).await.unwrap();
    let main = s.locals.iter().find(|b| b.name == "main").unwrap();
    assert_eq!((main.push_target.as_deref(), main.push_behind), (Some("origin/main"), Some(want("main"))));
    assert!(want("main") > 0);
}

/// No `refs/remotes/<r>/HEAD`: no default branch (the UI falls back to main/master/trunk).
#[tokio::test]
async fn a_remote_without_a_head_has_no_default_branch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["remote", "set-head", "origin", "-d"]);
    let (repo, workdir) = open(&r);
    let s = sidebar(&repo, &workdir, &Default::default()).await.unwrap();
    assert_eq!(s.remotes[0].default_branch, None);
    assert_eq!(serde_json::to_value(&s.remotes[0]).unwrap().get("defaultBranch"), None, "absent, not null");
}

#[tokio::test]
async fn sidebar_lists_every_section() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.commit("local only");
    let (repo, workdir) = open(&r);
    let s = sidebar(&repo, &workdir, &Default::default()).await.unwrap();
    let names: Vec<&str> = s.locals.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, vec!["feature/login", "hotfix", "main"]);
    let main = s.locals.iter().find(|b| b.name == "main").unwrap();
    assert!(main.is_head);
    assert_eq!(main.upstream.as_deref(), Some("refs/remotes/origin/main"));
    assert_eq!((main.ahead, main.behind), (1, 0));
    assert_eq!((main.push_target.as_deref(), main.push_behind), (Some("origin/main"), Some(0)));
    assert_eq!(main.summary, "local only");
    assert!(main.tip_time > 0);
    let hotfix = s.locals.iter().find(|b| b.name == "hotfix").unwrap();
    assert!(hotfix.worktree.as_deref().unwrap().ends_with("wt-hotfix"));
    assert_eq!(s.remotes.len(), 1);
    assert_eq!(s.remotes[0].name, "origin");
    let rnames: Vec<&str> = s.remotes[0].branches.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(rnames, vec!["feature/login", "main"], "origin/HEAD (symbolic) is skipped");
    // `fixtures::basic` set origin's HEAD to main (the stack base).
    assert_eq!(s.remotes[0].default_branch.as_deref(), Some("refs/remotes/origin/main"));
    assert_eq!(s.worktrees.len(), 2);
    assert!(s.worktrees[0].is_main && s.worktrees[0].is_current);
    assert!(!s.worktrees[1].is_current);
    assert_eq!(s.stashes.len(), 1);
    assert_eq!(s.stashes[0].message, "On main: Experiment");
    assert_eq!(s.tags.len(), 1);
    assert_eq!(s.tags[0].name, "v1.0");
    assert_eq!(s.tags[0].target, r.git(&["rev-parse", "v1.0^{commit}"]), "annotated tags peel to their commit");
    assert!(s.tags[0].time > 0);
    // The annotated tag's message; no mismatch on same-name upstreams.
    assert_eq!(s.tags[0].annotation.as_ref().map(|a| a.message.as_str()), Some("v1.0"));
    assert!(s.locals.iter().all(|b| b.upstream_mismatch.is_none()));
    r.git(&["tag", "light", "main"]);
    r.git(&["branch", "--set-upstream-to=origin/feature/login", "hotfix"]);
    let s = sidebar(&repo, &workdir, &Default::default()).await.unwrap();
    assert_eq!(s.tags.iter().find(|t| t.name == "light").unwrap().annotation, None);
    assert_eq!(
        s.locals.iter().find(|b| b.name == "hotfix").unwrap().upstream_mismatch.as_deref(),
        Some("origin/feature/login")
    );
}

#[tokio::test]
async fn last_push_prefers_push_then_fetch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (repo, _workdir) = open(&r);
    let lp = last_push(&repo, "refs/remotes/origin/main").unwrap().unwrap();
    assert_eq!(lp.kind, LastPushKind::Push);
    // A branch that only ever arrived by fetch.
    let origin = r.root().join("origin.git");
    r.git_in(&origin, &["branch", "fetched-only", "main"]);
    r.git(&["fetch", "-q", "origin"]);
    let lp = last_push(&repo, "refs/remotes/origin/fetched-only").unwrap().unwrap();
    assert_eq!(lp.kind, LastPushKind::Fetch);
    assert!(last_push(&repo, "refs/remotes/origin/nope").unwrap().is_none());
    assert!(last_push(&repo, "../../etc/passwd").is_err(), "only refs/remotes/* is accepted");
}

/// `git pull`'s reflog entry for the remote-tracking ref starts with "pull", not "fetch": it
/// still means "last seen on remote", not a push.
#[tokio::test]
async fn last_push_treats_a_pull_reflog_entry_as_a_fetch() {
    let r = TestRepo::new();
    r.commit("a");
    let (repo, _workdir) = open(&r);
    let common = repo.to_thread_local().common_dir().to_path_buf();
    let logs = common.join("logs/refs/remotes/origin");
    std::fs::create_dir_all(&logs).unwrap();
    let old = "0".repeat(40);
    let new = "1".repeat(40);
    std::fs::write(
        logs.join("main"),
        format!("{old} {new} Ada Lovelace <ada@example.com> 1700000000 +0000\tpull origin main: Fast-forward\n"),
    )
    .unwrap();
    let lp = last_push(&repo, "refs/remotes/origin/main").unwrap().unwrap();
    assert_eq!(lp.kind, LastPushKind::Fetch);
}

#[tokio::test]
async fn repo_info_parses_remotes_and_redacts_urls() {
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "gl", "https://ada:tok@gitlab.example.com/acme/shop.git"]);
    r.git(&["remote", "add", "gh", "git@github.com:owner/repo.git"]);
    let (repo, workdir) = open(&r);
    let info = repo_info(&repo, &workdir).await.unwrap();
    let gl = info.remotes.iter().find(|x| x.name == "gl").unwrap();
    assert_eq!(gl.url, "https://***@gitlab.example.com/acme/shop.git");
    assert_eq!(
        (gl.host.as_deref(), gl.path.as_deref(), gl.host_kind),
        (Some("gitlab.example.com"), Some("acme/shop"), HostKind::GitLab)
    );
    let gh = info.remotes.iter().find(|x| x.name == "gh").unwrap();
    assert_eq!(gh.host_kind, HostKind::GitHub);
    assert_eq!(info.main_worktree, None);
}

/// `repoInfo.remotes` must build on `details::remotes()` (so `origin`
/// sorts first, matching every other remote list in the app) rather than its own remote loop.
#[tokio::test]
async fn repo_info_lists_origin_first_like_every_other_remote_list() {
    let r = TestRepo::new();
    r.commit("a");
    // Alphabetically "aaa" sorts before "origin": only an origin-first rule (not plain
    // alphabetical order, and not git's own remote-add or iteration order) puts origin first.
    r.git(&["remote", "add", "aaa", "https://example.com/a/a.git"]);
    r.git(&["remote", "add", "origin", "https://example.com/o/o.git"]);
    let (repo, workdir) = open(&r);
    let info = repo_info(&repo, &workdir).await.unwrap();
    assert_eq!(info.remotes.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["origin", "aaa"]);
}

/// A remote reached only through an `insteadOf` alias still gets a
/// redacted URL and a parsed host.
#[tokio::test]
async fn repo_info_resolves_instead_of_aliases() {
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["config", "url.https://oauth2:tok@github.com/.insteadOf", "gh:"]);
    r.git(&["remote", "add", "origin", "gh:owner/repo.git"]);
    let (repo, workdir) = open(&r);
    let info = repo_info(&repo, &workdir).await.unwrap();
    assert_eq!(info.remotes[0].url, "https://***@github.com/owner/repo.git");
    assert_eq!(info.remotes[0].host_kind, HostKind::GitHub);
}

#[tokio::test]
async fn linked_worktree_reports_its_main_worktree() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let wt = r.root().join("wt-hotfix");
    let repo = gix::ThreadSafeRepository::discover(&wt).unwrap();
    let workdir = repo.work_dir().unwrap().to_path_buf();
    let info = repo_info(&repo, &workdir).await.unwrap();
    assert_eq!(
        info.main_worktree.as_deref(),
        Some(crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string().as_str())
    );
}

#[tokio::test]
async fn app_info_reports_versions() {
    let info = app_info(&cli()).await.unwrap();
    assert_eq!(info.app_version, env!("CARGO_PKG_VERSION"));
    assert!(info.git_version.starts_with('2'));
    use crate::updates::install::InstallKind;
    let p = app_info_payload((2, 40, 1), "0.2.0", InstallKind::Deb, Some(std::path::Path::new("/home/u")));
    assert_eq!(
        (p.git_version.as_str(), p.app_version.as_str(), p.build, p.install_kind, p.home.as_deref()),
        ("2.40.1", "0.2.0", None, InstallKind::Deb, Some("/home/u"))
    );
    // A local package build: the version, and its stamp apart.
    let p = app_info_payload((2, 40, 1), "0.2.0+202610072046.d1d4d7d", InstallKind::Unpackaged, None);
    assert_eq!((p.app_version.as_str(), p.build.as_deref()), ("0.2.0", Some("202610072046.d1d4d7d")));
}

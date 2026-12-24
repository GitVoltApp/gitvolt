//! Deterministic throwaway git repositories for tests and harness fixtures.

mod cache;
pub mod fixtures;
mod quick;
pub mod state;
pub mod write;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};

/// 2026-01-01T00:00:00Z. Every git call advances the clock by 60 s.
pub const BASE_TIME: i64 = 1_767_225_600;

/// Environment that isolates git from the developer's configuration. This also covers SSH: a
/// test that signs or verifies an SSH signature (`ssh-keygen -Y sign`/`git`'s own verification)
/// must never reach the developer's real `ssh-agent`, so `SSH_AUTH_SOCK`/`SSH_AGENT_PID` are
/// overridden to a socket path that can't exist. `Command::envs` overrides an inherited variable
/// of the same name, so this is enough even though the child process still inherits everything
/// else from this one.
pub fn isolated_git_env() -> Vec<(OsString, OsString)> {
    [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_AUTHOR_NAME", "Ada Lovelace"),
        ("GIT_AUTHOR_EMAIL", "ada@example.com"),
        ("GIT_COMMITTER_NAME", "Ada Lovelace"),
        ("GIT_COMMITTER_EMAIL", "ada@example.com"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("LC_ALL", "C"),
        ("SSH_AUTH_SOCK", "/nonexistent/gitvolt-test-no-ssh-agent"),
        ("SSH_AGENT_PID", ""),
        // git's upkeep after a commit, a fetch, a merge (a process or two each time), and its fsyncs: throwaway
        // repositories need neither. A test of the upkeep itself sets its own `GIT_CONFIG_COUNT`.
        ("GIT_CONFIG_COUNT", "3"),
        ("GIT_CONFIG_KEY_0", "maintenance.auto"),
        ("GIT_CONFIG_VALUE_0", "false"),
        ("GIT_CONFIG_KEY_1", "gc.auto"),
        ("GIT_CONFIG_VALUE_1", "0"),
        ("GIT_CONFIG_KEY_2", "core.fsync"),
        ("GIT_CONFIG_VALUE_2", "none"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect()
}

/// Puts `isolated_git_env` in this process's own environment too. The in-process gix reads the
/// global and system config, as the app must (`git lfs install` writes `filter.lfs.*` to
/// `~/.gitconfig`), so without this a developer's or CI runner's config still reaches the tests
/// that open a repository, and any git a test spawns without the isolated env. Each test binary
/// calls it before `main`, from a constructor.
///
/// # Safety
/// No other thread may be reading or writing the environment.
pub unsafe fn isolate_this_process() {
    for (k, v) in isolated_git_env() {
        // SAFETY: the caller's guarantee.
        unsafe { std::env::set_var(k, v) };
    }
    if let Some(path) = path_to_git_itself() {
        // SAFETY: the caller's guarantee.
        unsafe { std::env::set_var("PATH", path) };
    }
    // SAFETY: the caller's guarantee.
    unsafe { forget_the_outer_repo() };
}

/// Git for Windows's `cmd\git.exe` is a launcher: it starts `mingw64\bin\git.exe`, a process (8 ms) more for every
/// command. A `PATH` that finds the latter first; it sets up its own environment when started directly.
fn path_to_git_itself() -> Option<OsString> {
    if !cfg!(windows) {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let launcher = dirs.iter().find(|d| d.join("git.exe").is_file())?;
    let bin = launcher.parent()?.join("mingw64").join("bin");
    let found = launcher.file_name().is_some_and(|n| n.eq_ignore_ascii_case("cmd")) && bin.join("git.exe").is_file();
    if found { std::env::join_paths(std::iter::once(bin).chain(dirs)).ok() } else { None }
}

/// Where git finds a repository, when something git runs runs us: `git bisect run`, `rebase
/// --exec` or a hook puts these in the environment, and every fixture's `git init`/`commit` would
/// then write to that repository (a bisect over the e2e suite set `core.bare` in this one's).
const REPO_ENV: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

/// Drops `REPO_ENV` from this process's environment, so no git it spawns inherits them.
///
/// # Safety
/// No other thread may be reading or writing the environment.
pub unsafe fn forget_the_outer_repo() {
    for k in REPO_ENV {
        // SAFETY: the caller's guarantee.
        unsafe { std::env::remove_var(k) };
    }
}

#[cfg(test)]
ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn isolate_unit_tests() {
        // SAFETY: before `main`, so on the only thread.
        unsafe { isolate_this_process() }
    }
}

/// `None` if this machine can actually verify SSH-signed commits: `ssh-keygen` supports `-Y sign`
/// (OpenSSH 8.2+, what git's own SSH signing uses) and git is new enough to understand
/// `gpg.format = ssh` (2.34+). Otherwise `Some(reason)`, to print before skipping a test cleanly
/// rather than failing it. Probed with obviously-missing files: an unsupported `-Y` is rejected by
/// getopt before it ever looks at them, while a supported one fails later, on the missing
/// key/file, so no real key is needed just to tell those two cases apart.
pub fn ssh_signing_unavailable() -> Option<&'static str> {
    if std::process::Command::new("ssh-keygen").arg("-?").output().is_err() {
        return Some("ssh-keygen not installed");
    }
    let probe = std::process::Command::new("ssh-keygen")
        .args(["-Y", "sign", "-f", "/nonexistent-gitvolt-probe-key", "-n", "git", "/nonexistent-gitvolt-probe-file"])
        .output();
    let unsupported_flag = match &probe {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
            ["unknown option", "illegal option", "invalid option", "unknown command"].iter().any(|n| stderr.contains(n))
        }
        Err(_) => true,
    };
    if unsupported_flag {
        return Some("ssh-keygen doesn't support `-Y sign` (needs OpenSSH 8.2+)");
    }
    let git_new_enough = std::process::Command::new("git")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| crate::git::parse_version(&s))
        .is_some_and(|v| v >= (2, 34, 0));
    if !git_new_enough {
        return Some("git is too old for SSH commit signing (needs 2.34+)");
    }
    None
}

/// `None` if this machine has `gpg` to make throwaway keys and verify with them; otherwise
/// `Some(reason)`, to print before skipping a test cleanly.
pub fn gpg_signing_unavailable() -> Option<&'static str> {
    match std::process::Command::new("gpg").arg("--version").output() {
        Ok(out) if out.status.success() => None,
        _ => Some("gpg not installed"),
    }
}

/// A throwaway GnuPG home (short path: gpg-agent's socket lives in it), whose agent is stopped
/// when it drops. `program` is a `gpg.program` wrapper that points git at it. Never the user's
/// keyring: every call passes `--homedir`.
pub struct GpgHome {
    dir: tempfile::TempDir,
    pub program: PathBuf,
}

impl GpgHome {
    pub fn new() -> Self {
        // `/tmp` keeps the socket path short on Unix; Windows has no `/tmp` (nor that limit).
        let base = if cfg!(unix) { PathBuf::from("/tmp") } else { std::env::temp_dir() };
        let dir = tempfile::Builder::new().prefix("gpg").tempdir_in(base).expect("gpg tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir(&home).expect("gpg home");
        crate::platform::fs::set_mode(&home, 0o700).expect("chmod gpg home");
        let program = dir.path().join("gpg.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\nexec gpg --homedir {} \"$@\"\n", crate::platform::fs::to_git_path(&home)),
        )
        .expect("gpg wrapper");
        crate::platform::fs::set_mode(&program, 0o755).expect("chmod gpg wrapper");
        Self { dir, program }
    }

    /// The GnuPG home itself (`--homedir`).
    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    pub fn gpg(&self, args: &[&str]) -> std::process::Output {
        Command::new("gpg")
            .arg("--homedir")
            .arg(self.home())
            .args(["--batch", "--yes", "--pinentry-mode", "loopback", "--passphrase", ""])
            .args(args)
            .output()
            .expect("gpg")
    }
}

impl Default for GpgHome {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for GpgHome {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf").arg("--homedir").arg(self.home()).args(["--kill", "all"]).output();
    }
}

pub struct TestRepo {
    _tmp: Option<tempfile::TempDir>,
    root: PathBuf,
    path: PathBuf,
    clock: AtomicI64,
    counter: AtomicI64,
    /// The fixture cache's own build (`cache::restore`), which mustn't restore from the cache.
    building: bool,
    /// The object format asked for (`GIT_DEFAULT_HASH`), its origin's and its clones' too. `None`:
    /// git's default, which the same variable can set for a whole test run.
    format: Option<&'static str>,
}

impl TestRepo {
    pub fn new() -> Self {
        Self::new_in(None)
    }

    /// A SHA-1 repository and a SHA-256 one, for a test that must hold in both formats.
    pub fn both() -> [Self; 2] {
        ["sha1", "sha256"].map(|f| Self::new_in(Some(f)))
    }

    /// A SHA-1 repository whatever git's default (the showcase repositories, whose history streams
    /// spell SHA-1 ids).
    pub fn sha1() -> Self {
        Self::new_in(Some("sha1"))
    }

    /// `sha1`, at `<root>/repo`.
    pub fn sha1_at(root: &Path) -> Self {
        Self::init_in(root, Some("sha1"))
    }

    fn new_in(format: Option<&'static str>) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut repo = Self::init_in(tmp.path(), format);
        repo._tmp = Some(tmp);
        repo
    }

    pub fn init_at(root: &Path) -> Self {
        Self::init_in(root, None)
    }

    fn init_in(root: &Path, format: Option<&'static str>) -> Self {
        let path = root.join("repo");
        std::fs::create_dir_all(&path).expect("create repo dir");
        let repo = TestRepo {
            _tmp: None,
            root: root.to_path_buf(),
            path,
            clock: AtomicI64::new(BASE_TIME),
            counter: AtomicI64::new(0),
            building: false,
            format,
        };
        if cache::init(&repo.path, false, format) {
            repo.clock.fetch_add(60, Ordering::SeqCst); // the git call's
        } else {
            repo.git(&["init", "-q", "-b", "main"]);
        }
        repo
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The repository's hash.
    pub fn hash(&self) -> gix::hash::Kind {
        crate::oid::hash_of(&self.path).expect("the test repo's config")
    }

    /// A full id of the repository's format that no object has: `digit`, repeated.
    pub fn made_up_oid(&self, digit: char) -> String {
        digit.to_string().repeat(self.hash().len_in_hex())
    }

    pub fn set_clock(&self, unix: i64) {
        self.clock.store(unix, Ordering::SeqCst);
    }

    /// Runs git in the repository, each call a minute after the last. The commonest steps are done in this process,
    /// with the same result (`quick`).
    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.path, args)
    }

    pub fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        match self.run(dir, args) {
            Ok(out) => out,
            Err(e) => panic!("git {args:?} failed: {e}"),
        }
    }

    pub fn try_git(&self, args: &[&str]) -> Result<String, String> {
        self.run(&self.path, args)
    }

    pub fn try_git_in(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        self.run(dir, args)
    }

    fn run(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        let t = self.clock.fetch_add(60, Ordering::SeqCst);
        quick::run(dir, args, t).map_or_else(|| self.by_git(dir, args, t), Ok)
    }

    /// `run`, by git itself, at `t`.
    fn by_git(&self, dir: &Path, args: &[&str], t: i64) -> Result<String, String> {
        let date = format!("@{t} +0000");
        let out = Command::new("git")
            .current_dir(dir)
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", "-c", "core.hooksPath=/dev/null"])
            .args(args)
            .envs(isolated_git_env())
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .envs(self.format.map(|f| ("GIT_DEFAULT_HASH", f)))
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }

    pub fn write(&self, rel: &str, content: &str) {
        self.write_bytes(rel, content.as_bytes());
    }

    pub fn write_bytes(&self, rel: &str, bytes: &[u8]) {
        let p = self.path.join(rel);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).expect("create parent dir");
        }
        std::fs::write(p, bytes).expect("write file");
    }

    pub fn commit(&self, msg: &str) -> String {
        self.commit_as(msg, "Ada Lovelace", "ada@example.com")
    }

    pub fn commit_as(&self, msg: &str, name: &str, email: &str) -> String {
        let n = self.counter.fetch_add(1, Ordering::SeqCst);
        let file = format!("file_{n}.txt");
        self.write(&file, &format!("content {n}\n"));
        self.git(&["add", "--", &file]);
        let author = format!("{name} <{email}>");
        self.git(&["commit", "-q", "--author", &author, "-m", msg]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// Stages everything (`git add -A`) and commits it as the given author.
    pub fn commit_all_as(&self, msg: &str, name: &str, email: &str) -> String {
        self.git(&["add", "-A"]);
        let author = format!("{name} <{email}>");
        self.git(&["commit", "-q", "--author", &author, "-m", msg]);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn switch_new(&self, branch: &str) {
        self.git(&["switch", "-q", "-c", branch]);
    }

    pub fn switch(&self, branch: &str) {
        self.git(&["switch", "-q", branch]);
    }

    pub fn merge(&self, branch: &str, msg: &str) -> String {
        self.git(&["merge", "-q", "--no-ff", "-m", msg, branch]);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn tag(&self, name: &str, target: &str) {
        self.git(&["tag", "-a", "-m", name, name, target]);
    }

    pub fn add_origin(&self) -> PathBuf {
        let origin = self.root.join("origin.git");
        let origin_s = origin.to_str().expect("utf-8 path");
        if cache::init(&origin, true, self.format) {
            self.clock.fetch_add(60, Ordering::SeqCst); // the git call's
        } else {
            self.git_in(&self.root, &["init", "-q", "--bare", "-b", "main", origin_s]);
        }
        self.git(&["remote", "add", "origin", origin_s]);
        origin
    }

    pub fn push(&self, branch: &str) {
        self.git(&["push", "-q", "-u", "origin", branch]);
    }

    /// Two loose commits whose ids share their first four digits, and those digits. Only the two are written: it takes
    /// hundreds to find a pair.
    pub fn commits_sharing_a_short_id(&self) -> (String, [String; 2]) {
        use gix::objs::{Kind, Write, compute_hash};
        let repo = gix::open(&self.path).expect("the test repo");
        let tree = self.hash().empty_tree();
        let who = "A <a@example.com> 0 +0000";
        let mut seen = std::collections::HashMap::new();
        for i in 0.. {
            let text = format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nc{i}\n");
            let id = compute_hash(self.hash(), Kind::Commit, text.as_bytes()).expect("hash").to_string();
            if let Some(other) = seen.insert(id[..4].to_string(), text.clone()) {
                let ids = [other, text]
                    .map(|t| repo.objects.write_buf(Kind::Commit, t.as_bytes()).expect("write a commit").to_string());
                return (id[..4].to_string(), ids);
            }
        }
        unreachable!("ids run out before 65,537")
    }

    /// Modifies the tracked `file_0.txt` and stashes it (requires at least one commit).
    pub fn stash(&self, msg: &str) {
        self.write("file_0.txt", "stashed change\n");
        self.git(&["stash", "push", "-q", "-m", msg]);
    }

    pub fn add_worktree(&self, name: &str, branch: &str) -> PathBuf {
        let p = self.root.join(format!("wt-{name}"));
        self.git(&["worktree", "add", "-q", p.to_str().expect("utf-8 path"), branch]);
        p
    }
}

impl Default for TestRepo {
    fn default() -> Self {
        Self::new()
    }
}

/// Written into a fixture's root directory. The harness's write guard allows
/// writes only to repositories inside a marked directory, and `gitvolt-harness fixture` clears
/// only a marked directory.
pub const FIXTURE_MARKER: &str = ".gitvolt-fixture";

impl TestRepo {
    /// An executable `.git/hooks/<name>` running `script` (give it its own `#!/bin/sh` line).
    pub fn hook(&self, name: &str, script: &str) -> &Self {
        let p = self.path.join(".git/hooks").join(name);
        std::fs::create_dir_all(p.parent().expect("hooks dir")).expect("create hooks dir");
        std::fs::write(&p, script).expect("write hook");
        crate::platform::fs::set_mode(&p, 0o755).expect("chmod hook");
        self
    }

    /// A hook in the bare origin (`add_origin`): a server-side script (`pre-receive`,
    /// `post-receive`) whose output reaches the pusher as `remote:` lines.
    pub fn origin_hook(&self, name: &str, script: &str) -> &Self {
        let p = self.root.join("origin.git/hooks").join(name);
        std::fs::create_dir_all(p.parent().expect("hooks dir")).expect("create hooks dir");
        std::fs::write(&p, script).expect("write hook");
        crate::platform::fs::set_mode(&p, 0o755).expect("chmod hook");
        self
    }

    /// A clone of the origin at `<root>/<name>`, with its own identity: another developer.
    pub fn clone_origin(&self, name: &str) -> PathBuf {
        let dir = self.root.join(name);
        if !dir.exists() {
            let origin = self.root.join("origin.git");
            self.git_in(
                &self.root,
                &["clone", "-q", origin.to_str().expect("utf-8 path"), dir.to_str().expect("utf-8 path")],
            );
            self.git_in(&dir, &["config", "user.name", "Grace Hopper"]);
            self.git_in(&dir, &["config", "user.email", "grace@example.com"]);
        }
        dir
    }

    /// Another developer's push: in the `elsewhere` clone, commits `file` on `branch` (created
    /// from the origin's when missing) and pushes it.
    pub fn push_from_clone(&self, branch: &str, file: &str, content: &str, message: &str) {
        let cloned = !self.root.join("elsewhere").exists();
        let dir = self.clone_origin("elsewhere");
        if cloned {
            self.clock.fetch_add(60, Ordering::SeqCst); // nothing to fetch yet
        } else {
            self.git_in(&dir, &["fetch", "-q", "origin"]);
        }
        if self.try_git_in(&dir, &["switch", "-q", branch]).is_err() {
            self.git_in(&dir, &["switch", "-q", "-c", branch, &format!("origin/{branch}")]);
        }
        self.git_in(&dir, &["merge", "-q", "--ff-only", "@{upstream}"]);
        std::fs::write(dir.join(file), content).expect("write file");
        self.git_in(&dir, &["add", file]);
        self.git_in(&dir, &["commit", "-q", "-m", message]);
        self.git_in(&dir, &["push", "-q", "origin", branch]);
    }

    /// SSH commit signing, in this repo's own config: a throwaway ed25519 key
    /// (`ssh-keygen -N ''`), `gpg.format=ssh`, `commit.gpgsign=true`, `user.signingkey`, an
    /// allowed-signers file, and `gpg.ssh.program` = a wrapper that counts each `-Y sign` in
    /// `<root>/sign-count`, then runs `ssh-keygen`. `false` (with the reason printed) when this
    /// machine can't sign. TestRepo's own commits stay unsigned (`-c commit.gpgsign=false`).
    pub fn signing_ssh(&self) -> bool {
        if let Some(why) = ssh_signing_unavailable() {
            eprintln!("skipping SSH signing: {why}");
            return false;
        }
        let key = self.root.join("signing_key");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "ada@example.com", "-f"])
            .arg(&key)
            .status()
            .expect("ssh-keygen");
        assert!(made.success(), "ssh-keygen failed");
        let public = std::fs::read_to_string(key.with_extension("pub")).expect("public key");
        let allowed = self.root.join("allowed_signers");
        std::fs::write(&allowed, format!("ada@example.com {public}")).expect("allowed signers");
        let wrapper = self.root.join("count-sign");
        let counter = self.root.join("sign-count");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\ncase \"$*\" in *\"-Y sign\"*) echo sign >> '{}';; esac\nexec ssh-keygen \"$@\"\n",
                crate::platform::fs::to_git_path(&counter)
            ),
        )
        .expect("wrapper");
        crate::platform::fs::set_mode(&wrapper, 0o755).expect("chmod wrapper");
        for (k, v) in [
            ("gpg.format", "ssh".to_string()),
            ("commit.gpgsign", "true".to_string()),
            ("user.signingkey", key.display().to_string()),
            ("gpg.ssh.allowedSignersFile", allowed.display().to_string()),
            ("gpg.ssh.program", wrapper.display().to_string()),
        ] {
            self.git(&["config", k, &v]);
        }
        true
    }

    /// GPG commit signing: a fresh key in a throwaway GnuPG home (ultimately
    /// trusted there), `gpg.format=openpgp`, `user.signingkey`, `commit.gpgsign=true` and
    /// `gpg.program` = the home's wrapper, in this repo's own config. `None`, with the reason
    /// printed, when this machine can't make a key. Keep the home alive for the test.
    pub fn signing_gpg(&self) -> Option<GpgHome> {
        if let Some(why) = gpg_signing_unavailable() {
            eprintln!("skipping GPG signing: {why}");
            return None;
        }
        let home = GpgHome::new();
        let made = home.gpg(&["--quick-generate-key", "Ada Lovelace <ada@example.com>", "ed25519", "sign", "never"]);
        if !made.status.success() {
            eprintln!(
                "skipping GPG signing: gpg can't make a key here ({})",
                String::from_utf8_lossy(&made.stderr).trim()
            );
            return None;
        }
        let listing = String::from_utf8_lossy(&home.gpg(&["--list-secret-keys", "--with-colons"]).stdout).into_owned();
        let fpr = listing.lines().find(|l| l.starts_with("fpr:"))?.split(':').nth(9)?.to_string();
        let program = home.program.to_str()?.to_string();
        for (k, v) in [
            ("gpg.format", "openpgp"),
            ("commit.gpgsign", "true"),
            ("user.signingkey", fpr.as_str()),
            ("gpg.program", program.as_str()),
        ] {
            self.git(&["config", k, v]);
        }
        Some(home)
    }

    /// How many times the `signing_ssh` wrapper was asked to sign.
    pub fn sign_count(&self) -> usize {
        std::fs::read_to_string(self.root.join("sign-count")).map(|s| s.lines().count()).unwrap_or(0)
    }

    /// Marks this repo's root as a fixture (the harness write guard).
    pub fn mark_fixture(&self) -> &Self {
        std::fs::write(self.root.join(FIXTURE_MARKER), "").expect("write fixture marker");
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_returns_full_sha() {
        let r = TestRepo::new();
        let sha = r.commit("first");
        assert_eq!(sha.len(), r.hash().len_in_hex());
        assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn histories_are_reproducible() {
        let a = TestRepo::new();
        let b = TestRepo::new();
        for r in [&a, &b] {
            r.commit("one");
            r.commit_as("two", "Grace Hopper", "grace@example.com");
        }
        assert_eq!(a.git(&["rev-parse", "HEAD"]), b.git(&["rev-parse", "HEAD"]));
    }

    #[test]
    fn basic_fixture_builds() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert!(r.root().join("wt-hotfix").is_dir());
        assert_eq!(r.git(&["stash", "list"]).lines().count(), 1);
        assert_eq!(r.git(&["symbolic-ref", "refs/remotes/origin/HEAD"]), "refs/remotes/origin/main");
    }

    #[test]
    fn details_fixture_builds() {
        let r = TestRepo::new();
        fixtures::details(&r);
        assert_eq!(r.git(&["rev-list", "--count", "HEAD"]), "4");
        assert_eq!(r.git(&["rev-list", "--parents", "-n1", "HEAD"]).split(' ').count(), 3, "HEAD is a merge");
        let status = r.git(&["status", "--porcelain"]);
        assert!(status.contains("M  src/app.php"), "{status}");
        assert!(status.contains(" M docs/manual.txt"), "{status}");
        assert!(status.contains("?? notes.txt"), "{status}");
        assert_eq!(r.git(&["remote", "get-url", "origin"]), "https://gitlab.example.com/group/project.git");
        assert!(std::fs::metadata(r.path().join("big.txt")).unwrap().len() > 2 * 1024 * 1024);
    }

    #[test]
    fn long_history_fixture_builds() {
        let r = TestRepo::new();
        fixtures::long_history(&r);
        assert_eq!(r.git(&["rev-list", "--count", "--no-merges", "HEAD"]), "60");
        assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Commit 59");
        assert_eq!(r.git(&["log", "-1", "--format=%s", "HEAD~59"]), "Commit 00");
    }

    #[test]
    fn diff_view_fixture_builds() {
        let r = TestRepo::new();
        fixtures::diff_view(&r);
        assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Edit far down");
        let diff = r.git(&["diff", "HEAD~1", "HEAD", "--", "long.txt"]);
        assert!(diff.contains("@@ -117,7 +117,7 @@"), "first change at line 120: {diff}");
        assert!(diff.contains("-line 150\n-line 151\n-line 152\n"), "{diff}");
        assert!(diff.contains("+inserted line"), "{diff}");
        let ledger = r.git(&["diff", "-U0", "HEAD~1", "HEAD", "--", "ledger.php"]);
        assert!(ledger.contains("@@ -1654,0 +1655,2 @@"), "two lines inserted after 1654: {ledger}");
        let mixed = r.git(&["diff", "HEAD~1", "HEAD", "--", "mixed.txt"]);
        assert!(mixed.contains("-long 050 "), "long deleted lines: {mixed}");
        assert!(mixed.contains("-    row 120\n") && mixed.contains("+\trow 120\n"), "re-indented block: {mixed}");
        assert!(
            r.git(&["diff", "-w", "HEAD~1", "HEAD", "--", "mixed.txt"]).lines().all(|l| !l.contains("row 12")),
            "whitespace-only"
        );
        assert!(
            mixed.contains("-    row 150\n") && mixed.contains("+\trow 153\n"),
            "second re-indented block: {mixed}"
        );
        assert!(
            r.git(&["diff", "-w", "HEAD~1", "HEAD", "--", "mixed.txt"]).lines().all(|l| !l.contains("row 15")),
            "whitespace-only too"
        );
        assert!(
            mixed.contains("+row 135 changed\n") && mixed.contains("+row 175 changed\n"),
            "real changes after each re-indent: {mixed}"
        );
        assert!(
            std::fs::read_to_string(r.path().join("mixed.txt")).unwrap().starts_with(&format!(
                "{}long 020 wrapping",
                (1..20).map(|i| format!("row {i:03}\n")).collect::<String>()
            )),
            "a long unchanged line 20"
        );
    }

    #[test]
    fn tiny_png_is_a_valid_png() {
        let png = fixtures::tiny_png(6, 4, [0, 0, 255, 255]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 6);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 4);
        assert!(png.ends_with(&[0xAE, 0x42, 0x60, 0x82]), "IEND chunk CRC");
    }

    #[test]
    fn hooks_are_executable_and_run() {
        let r = TestRepo::new();
        r.commit("base");
        let marker = r.root().join("hook-ran");
        r.hook("post-commit", &format!("#!/bin/sh\ntouch {}\n", crate::platform::fs::to_git_path(&marker)));
        // TestRepo's own git runs no hooks (core.hooksPath=/dev/null); plain git does.
        std::process::Command::new("git")
            .current_dir(r.path())
            .envs(isolated_git_env())
            .args(["-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "x"])
            .status()
            .unwrap();
        assert!(marker.exists());
    }

    #[cfg(unix)] // signing: the test's gpg/ssh-keygen wrappers are sh scripts (not yet on Windows)
    #[test]
    fn signing_ssh_signs_only_commits_that_ask_and_counts_them() {
        let r = TestRepo::new();
        r.commit("base");
        if !r.signing_ssh() {
            return;
        }
        assert_eq!(r.sign_count(), 0, "the fixture's own commits stay unsigned");
        let out = std::process::Command::new("git")
            .current_dir(r.path())
            .envs(isolated_git_env())
            .args(["commit", "-q", "--allow-empty", "-m", "signed"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(r.sign_count(), 1);
        let verdict = r.git(&["log", "-1", "--format=%G?"]);
        assert!(verdict == "G" || verdict == "U", "{verdict}");
        assert_eq!(r.sign_count(), 1, "verifying isn't signing");
    }

    #[test]
    fn mark_fixture_writes_the_marker_in_the_root() {
        let r = TestRepo::new();
        r.mark_fixture();
        assert!(r.root().join(FIXTURE_MARKER).is_file());
    }
}

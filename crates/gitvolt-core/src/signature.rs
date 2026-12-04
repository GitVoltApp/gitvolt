//! Commit signature status through the user's own gpg/ssh configuration.

use crate::error::GbError;
use crate::git::{GitCli, GitInvocation};
use crate::payload::{SignatureKind, SignaturePayload};
use gix::ObjectId;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// git's signature placeholders, NUL-separated: status `%G?`, signer `%GS`, key `%GK`, fingerprint
/// `%GF` and trust `%GT`.
pub const SIGNATURE_FORMAT: &str = "--format=%G?%x00%GS%x00%GK%x00%GF%x00%GT";

pub fn unsigned() -> SignaturePayload {
    SignaturePayload {
        kind: SignatureKind::Unsigned,
        signer: String::new(),
        key: String::new(),
        fingerprint: String::new(),
        trust: String::new(),
        detail: None,
    }
}

/// Parses `SIGNATURE_FORMAT`'s output. `signed` says whether the raw commit has a
/// `gpgsig` header: git answers `N` when it can't verify at all (for example SSH signing without
/// `gpg.ssh.allowedSignersFile`), and that must not read as "not signed".
pub fn parse_signature_status(stdout: &[u8], stderr: &str, signed: bool) -> SignaturePayload {
    let text = String::from_utf8_lossy(stdout);
    let mut f = text.trim_end_matches('\n').split('\0');
    let mut next = || f.next().unwrap_or("").to_string();
    let (code, signer, key, fingerprint, trust) = (next(), next(), next(), next(), next());
    let trust = if trust == "undefined" { String::new() } else { trust };
    let git_says =
        stderr.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| l.trim_start_matches("error: ").to_string());
    let (kind, detail) = match code.as_str() {
        "G" => (SignatureKind::Verified, None),
        "U" => (SignatureKind::Unverified, Some("Good signature from a key that isn't trusted".to_string())),
        "B" => (SignatureKind::Bad, Some("Bad signature".to_string())),
        "R" => (SignatureKind::Bad, Some("Good signature made by a revoked key".to_string())),
        "X" => (SignatureKind::Expired, Some("Good signature that has expired".to_string())),
        "Y" => (SignatureKind::Expired, Some("Good signature made by an expired key".to_string())),
        "E" => {
            (SignatureKind::UnknownKey, git_says.or(Some("The signature can't be checked (missing key?)".to_string())))
        }
        _ if signed => {
            (SignatureKind::UnknownKey, git_says.or(Some("Signed, but git couldn't verify the signature".to_string())))
        }
        _ => (SignatureKind::Unsigned, None),
    };
    SignaturePayload { kind, signer, key, fingerprint, trust, detail }
}

/// The commit's signature status. An OpenPGP signature is checked by one `gpg --verify` of the
/// signature and payload read in process (`verify_openpgp`); anything else (SSH, X.509), or a gpg
/// that can't be run, goes through `git log --format=%G?…` as before. Both give the same verdict.
/// `tmp`: a private directory for the signature file gpg reads.
pub async fn signature_status(
    cli: &GitCli,
    cwd: &Path,
    tmp: &Path,
    id: ObjectId,
    signed: bool,
) -> Result<SignaturePayload, GbError> {
    signature_status_within(cli, cwd, tmp, id, signed, GPG_TIMEOUT).await
}

/// `signature_status`, with gpg given `timeout` (tests).
pub(crate) async fn signature_status_within(
    cli: &GitCli,
    cwd: &Path,
    tmp: &Path,
    id: ObjectId,
    signed: bool,
    timeout: Duration,
) -> Result<SignaturePayload, GbError> {
    if !signed {
        return Ok(unsigned());
    }
    if let Some(s) = verify_openpgp(cli, cwd, tmp, id, timeout).await {
        return Ok(s);
    }
    git_signature_status(cli, cwd, id).await
}

/// The status as `git log %G?…` reports it (git runs gpg, ssh-keygen or gpgsm itself).
pub async fn git_signature_status(cli: &GitCli, cwd: &Path, id: ObjectId) -> Result<SignaturePayload, GbError> {
    let id = id.to_string();
    let out = cli
        .run(GitInvocation::new(cwd, ["log", "-1", "--no-show-signature", SIGNATURE_FORMAT, id.as_str(), "--"]))
        .await?;
    Ok(parse_signature_status(&out.stdout, &out.stderr, true))
}

/// The header that carries this object format's signature (git's `gpg_sig_headers`).
fn signature_header(hash: gix::hash::Kind) -> &'static [u8] {
    // gix is built for SHA-1 only here; a SHA-256 repository would sign in `gpgsig-sha256`.
    #[allow(unreachable_patterns)]
    match hash {
        gix::hash::Kind::Sha1 => b"gpgsig",
        _ => b"gpgsig-sha256",
    }
}

/// git's `parse_buffer_signed_by_header`: the signature in `header` (continuation lines
/// unindented) and the payload it signs, which is the commit without any `gpgsig*` header
/// (another object format's signature is left out too). `None` when there's no such header.
pub fn split_signed(raw: &[u8], header: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (mut signature, mut payload) = (Vec::new(), Vec::new());
    let (mut in_signature, mut saw_signature, mut other_signature) = (false, false, false);
    let mut at = 0;
    while at < raw.len() {
        let mut next = raw[at..].iter().position(|b| *b == b'\n').map_or(raw.len(), |i| at + i + 1);
        let line = &raw[at..next];
        let sig = if in_signature && line.first() == Some(&b' ') {
            Some(&line[1..])
        } else if line.starts_with(header) && line.get(header.len()) == Some(&b' ') {
            other_signature = false;
            Some(&line[header.len() + 1..])
        } else {
            if line.starts_with(b"gpgsig") {
                other_signature = true;
            } else if other_signature && line.first() != Some(&b' ') {
                other_signature = false;
            }
            None
        };
        match sig {
            Some(s) => {
                signature.extend_from_slice(s);
                saw_signature = true;
                in_signature = true;
            }
            None => {
                if line.first() == Some(&b'\n') {
                    // The blank line: the message follows, all of it payload.
                    next = raw.len();
                }
                if !other_signature {
                    payload.extend_from_slice(&raw[at..next]);
                }
                in_signature = false;
            }
        }
        at = next;
    }
    saw_signature.then_some((signature, payload))
}

/// An OpenPGP armor, the way git tells formats apart when verifying (`get_format_by_sig`).
pub fn is_openpgp(signature: &[u8]) -> bool {
    signature.starts_with(b"-----BEGIN PGP SIGNATURE-----") || signature.starts_with(b"-----BEGIN PGP MESSAGE-----")
}

/// The last `gpg.program` or `gpg.openpgp.program` in `config`'s order (git's
/// `git_gpg_config`: both set the OpenPGP program, whichever is read last wins), from fully
/// trusted sections only.
fn last_gpg_program(config: &gix::config::File) -> Option<gix::bstr::BString> {
    let mut found = None;
    for section in config.sections() {
        let sub = section.header().subsection_name().map(|s| s.to_ascii_lowercase());
        let ours =
            section.header().name().eq_ignore_ascii_case(b"gpg") && matches!(sub.as_deref(), None | Some(b"openpgp"));
        if ours
            && section.meta().trust == gix::sec::Trust::Full
            && let Some(v) = section.values("program").pop()
        {
            found = Some(v);
        }
    }
    found
}

/// git's OpenPGP program (a path: `~/` is the home), else `gpg`. The repository's resolved
/// config (system, global, local, includes followed), then the profile's include
/// (`GitCli::include_path`, passed to git as `-c`, so read last) with its own includes followed.
fn gpg_program(repo: &gix::Repository, include: Option<&Path>) -> std::path::PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let from_include = include.and_then(|p| {
        let mut file = gix::config::File::from_path_no_includes(p.to_path_buf(), gix::config::Source::Api).ok()?;
        let options = gix::config::file::init::Options {
            includes: gix::config::file::includes::Options::follow_without_conditional(home.as_deref()),
            lossy: true,
            ignore_io_errors: true,
        };
        let _ = file.resolve_includes(options);
        last_gpg_program(&file)
    });
    let value = from_include.or_else(|| last_gpg_program(repo.config_snapshot().plumbing())).filter(|v| !v.is_empty());
    // A value that isn't a path here (ill-formed UTF-8 on Windows) falls back to the default too.
    let Some(path) = value.and_then(|v| gix::path::from_bstring(v).ok()) else { return "gpg".into() };
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => Path::new(&home).join(rest),
        _ => path,
    }
}

/// git's `parse_gpg_output` and the `SIGNATURE_FORMAT` fields it would print from gpg's
/// status lines: one GOODSIG/BADSIG/ERRSIG/EXPSIG/EXPKEYSIG/REVKEYSIG (a second one is an error,
/// 'E'), VALIDSIG's fingerprint, TRUST_*'s level. A good signature from a key whose validity is
/// undefined or never is 'U' (pretty.c); marginal, full and ultimate are 'G', as git shows them.
pub fn gpg_status_as_git_format(status: &str) -> Vec<u8> {
    const RESULTS: [(char, &str); 6] = [
        ('G', "GOODSIG "),
        ('B', "BADSIG "),
        ('E', "ERRSIG "),
        ('X', "EXPSIG "),
        ('Y', "EXPKEYSIG "),
        ('R', "REVKEYSIG "),
    ];
    const LEVELS: [&str; 5] = ["UNDEFINED", "NEVER", "MARGINAL", "FULLY", "ULTIMATE"];
    let (mut result, mut signer, mut key, mut fingerprint, mut trust) = ('N', "", "", "", 0usize);
    let mut exclusive = 0;
    let error = || b"E\0\0\0\0undefined".to_vec();
    for line in status.lines() {
        let Some(line) = line.strip_prefix("[GNUPG:] ") else { continue };
        if let Some((code, rest)) = RESULTS.iter().find_map(|(c, p)| line.strip_prefix(p).map(|r| (*c, r))) {
            exclusive += 1;
            if exclusive > 1 {
                return error();
            }
            result = code;
            let (k, uid) = rest.split_once(' ').unwrap_or((rest, ""));
            key = k;
            if code != 'E' && !uid.is_empty() {
                signer = uid;
            }
        } else if let Some(rest) = line.strip_prefix("VALIDSIG ") {
            fingerprint = rest.split(' ').next().unwrap_or("");
        } else if let Some(rest) = line.strip_prefix("TRUST_") {
            match LEVELS.iter().position(|l| *l == rest.split(' ').next().unwrap_or("")) {
                Some(level) => trust = level,
                None => return error(),
            }
        }
    }
    let code = if result == 'G' && trust < 2 { 'U' } else { result };
    format!("{code}\0{signer}\0{key}\0{fingerprint}\0{}", LEVELS[trust].to_ascii_lowercase()).into_bytes()
}

/// One `gpg --verify` of an OpenPGP-signed commit, with the arguments git gives it. `None` when the
/// commit isn't OpenPGP-signed, or gpg couldn't be run or answered oddly: git decides then.
/// How long gpg may take to check one signature before the check says it didn't answer.
pub const GPG_TIMEOUT: Duration = Duration::from_secs(10);

/// What gpg is handed: the program, the signature (in a 0600 temp file in the app's private
/// temp dir, removed on drop) and the payload.
struct GpgCheck {
    program: PathBuf,
    signature: tempfile::NamedTempFile,
    payload: Vec<u8>,
}

/// Blocking: opens the repository afresh (`gpg.program` may have changed since it was opened),
/// splits the commit and writes the signature file. `Ok(None)`: not an OpenPGP signature.
fn prepare_gpg_check(
    cwd: &Path,
    tmp: &Path,
    include: Option<&Path>,
    id: ObjectId,
) -> Result<Option<GpgCheck>, GbError> {
    let repo = gix::open(cwd).map_err(crate::error::gix_err)?;
    let raw = crate::details::read_commit(&repo, id)?;
    let Some((signature, payload)) = split_signed(&raw, signature_header(repo.object_hash())) else { return Ok(None) };
    if !is_openpgp(&signature) {
        return Ok(None);
    }
    let program = gpg_program(&repo, include);
    let mut file = tempfile::Builder::new().prefix("signature-").tempfile_in(tmp)?;
    std::io::Write::write_all(&mut file, &signature)?;
    Ok(Some(GpgCheck { program, signature: file, payload }))
}

/// "Couldn't check": gpg hung, crashed or printed no status. Not settled, so it's asked again
/// after `UNSETTLED_TTL`.
fn gpg_did_not_answer(why: &str) -> SignaturePayload {
    SignaturePayload {
        kind: SignatureKind::UnknownKey,
        detail: Some(format!("gpg didn't answer ({why})")),
        ..unsigned()
    }
}

/// One `gpg --verify` of an OpenPGP-signed commit, with the arguments git gives it. `None` when the
/// commit isn't OpenPGP-signed or gpg can't be started at all: git decides then. A gpg that hangs
/// past `timeout`, fails or prints no status gives `gpg_did_not_answer`, never a second try
/// through git (which would run the same gpg again).
async fn verify_openpgp(
    cli: &GitCli,
    cwd: &Path,
    tmp: &Path,
    id: ObjectId,
    timeout: Duration,
) -> Option<SignaturePayload> {
    let (dir, tmp_dir, include) = (cwd.to_path_buf(), tmp.to_path_buf(), cli.include_path());
    let check =
        crate::api::blocking(move || prepare_gpg_check(&dir, &tmp_dir, include.as_deref(), id)).await.ok()??;
    let args: [std::ffi::OsString; 5] = [
        "--keyid-format=long".into(),
        "--status-fd=1".into(),
        "--verify".into(),
        check.signature.path().into(),
        "-".into(),
    ];
    // gpg exits 1 for a bad signature and 2 when it can't check one (no public key).
    let inv = GitInvocation::new(cwd, args).stdin(check.payload).ok_exit(1).ok_exit(2).timeout(Some(timeout));
    let out = match cli.run_program(&check.program, inv).await {
        Ok(out) => out,
        Err(e) if crate::git::is_spawn_failure(&e) => return None,
        Err(e) => {
            let why = if e.message.contains("timed out") {
                format!("no answer in {}s", timeout.as_secs_f32())
            } else {
                e.message
            };
            return Some(gpg_did_not_answer(&why));
        }
    };
    let status = String::from_utf8_lossy(&out.stdout);
    if !status.contains("[GNUPG:] ") {
        return Some(gpg_did_not_answer("no status"));
    }
    Some(parse_signature_status(&gpg_status_as_git_format(&status), "", true))
}

/// How long a verdict that depends on what's trusted right now (an unknown key, an untrusted
/// one) is reused: a key imported or trusted outside GitVolt shows within this.
pub const UNSETTLED_TTL: Duration = Duration::from_secs(60);

/// The modification times of the git config files a verdict can depend on (`gpg.program`,
/// `gpg.ssh.allowedSignersFile`…): the repository's and its worktree's, the system and global
/// ones, the profile include, and `loaded` (every file the repository's config was read from,
/// includes too: `config_files`). Only metadata is read. Blocking.
pub fn config_stamp(
    git_dir: &Path,
    common_dir: &Path,
    include: Option<&Path>,
    loaded: Vec<PathBuf>,
) -> Vec<Option<SystemTime>> {
    config_paths(git_dir, common_dir, include, loaded)
        .iter()
        .map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok())
        .collect()
}

/// The files `config_stamp` stamps, whether they exist or not.
pub fn config_paths(git_dir: &Path, common_dir: &Path, include: Option<&Path>, loaded: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut files = vec![common_dir.join("config"), git_dir.join("config.worktree")];
    let truthy = |v: std::ffi::OsString| {
        !matches!(v.to_string_lossy().to_ascii_lowercase().as_str(), "" | "0" | "false" | "no" | "off")
    };
    if !std::env::var_os("GIT_CONFIG_NOSYSTEM").is_some_and(truthy) {
        files
            .push(std::env::var_os("GIT_CONFIG_SYSTEM").map_or_else(|| PathBuf::from("/etc/gitconfig"), PathBuf::from));
    }
    match std::env::var_os("GIT_CONFIG_GLOBAL") {
        Some(global) => files.push(global.into()),
        None => {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let xdg = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".config")));
            files.extend(xdg.map(|x| x.join("git").join("config")));
            files.extend(home.map(|h| h.join(".gitconfig")));
        }
    }
    files.extend(include.map(Path::to_path_buf));
    for f in loaded {
        if !files.contains(&f) {
            files.push(f);
        }
    }
    files
}

/// Every file `repo`'s config was read from (system, global, local, included ones), in order.
pub fn config_files(repo: &gix::Repository) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for section in repo.config_snapshot().plumbing().sections() {
        if let Some(p) = &section.meta().path
            && !out.contains(p)
        {
            out.push(p.clone());
        }
    }
    out
}

struct CachedVerdict {
    value: SignaturePayload,
    /// `None`: kept for the session (a settled verdict). Otherwise until this instant, and only
    /// while the config files are as they were (`stamp`).
    until: Option<Instant>,
    stamp: Vec<Option<SystemTime>>,
    used: u64,
}

/// Signature verdicts keyed by (the repository's git directory, commit id), at most `cap`; the
/// least recently used goes first. The signature bytes never change, but git's verdict depends
/// on the keyring, the trust database and the config (`gpg.ssh.allowedSignersFile`,
/// `gpg.program`), which differ per repository. A settled verdict (verified, bad, expired,
/// unsigned) is kept for the session; an unknown key or an untrusted one for `UNSETTLED_TTL`, and
/// never past a change to a config file (`config_stamp`), so setting up `allowedSignersFile`
/// shows on the very next look.
pub struct SignatureCache {
    cap: usize,
    entries: HashMap<(PathBuf, ObjectId), CachedVerdict>,
    clock: u64,
}

impl SignatureCache {
    pub fn new(cap: usize) -> Self {
        Self { cap: cap.max(1), entries: HashMap::new(), clock: 0 }
    }

    pub fn get(&mut self, key: &(PathBuf, ObjectId), stamp: &[Option<SystemTime>]) -> Option<SignaturePayload> {
        self.clock += 1;
        let e = self.entries.get_mut(key)?;
        if e.until.is_some_and(|t| Instant::now() >= t || e.stamp != stamp) {
            self.entries.remove(key);
            return None;
        }
        e.used = self.clock;
        Some(e.value.clone())
    }

    /// Keeps `value`, except that an unsettled verdict never replaces a settled one (a check that
    /// raced a slower, definitive one, or gpg not answering once).
    pub fn put(&mut self, key: (PathBuf, ObjectId), value: SignaturePayload, stamp: Vec<Option<SystemTime>>) {
        self.clock += 1;
        if !settled(value.kind) && self.entries.get(&key).is_some_and(|e| e.until.is_none()) {
            return;
        }
        let until = (!settled(value.kind)).then(|| Instant::now() + UNSETTLED_TTL);
        self.entries.insert(key, CachedVerdict { value, until, stamp, used: self.clock });
        while self.entries.len() > self.cap {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone()) else { break };
            self.entries.remove(&oldest);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Whether a verdict holds for the session. An unknown key and an unverified signature both
/// change when the user trusts the key (or adds it to the allowed signers).
pub fn settled(kind: SignatureKind) -> bool {
    !matches!(kind, SignatureKind::UnknownKey | SignatureKind::Unverified)
}

#[cfg(test)]
mod tests;

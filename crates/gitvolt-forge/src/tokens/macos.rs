//! macOS: the login Keychain as the tokens' store (`MacKeychain`, under `one_item::OneItem`), and
//! the in-app update's hand-off of them to the new build (`handoff`), with its code-signature checks.
//!
//! The checks are on running code against GitVolt's designated requirement
//! ([`DESIGNATED_REQUIREMENT`]: the bundle id and GitVolt's own signing certificate, the identity macOS
//! keeps folder permissions by across updates, docs/releasing.md › macOS signing): the sender checks its
//! child by pid (its own, not yet reaped, so the pid can't be another's), the receiver the process at
//! the socket's other end by its audit token. Never the file on disk, which could be swapped between
//! the check and the run. The new bundle's static signature is checked too, first, so nothing else
//! is started at all. Keychain interaction is off throughout: a hand-off never prompts.

use super::handoff;
use super::one_item::{HandedOff, ListedBackend, OneItem, encode, item_name};
use super::{BackendError, SecretBackend};
use core_foundation::base::TCFType;
use core_foundation::data::CFData;
use core_foundation::url::CFURL;
use gitvolt_core::redact::redact;
use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
use security_framework::os::macos::code_signing::{Flags, GuestAttributes, SecCode, SecRequirement, SecStaticCode};
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::os::macos::passwords::find_generic_password;
use std::collections::BTreeMap;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// GitVolt's designated requirement, the same in every release signed with its certificate
/// (SECURITY.md › Signing). Rotating the certificate changes it here too.
pub const DESIGNATED_REQUIREMENT: &str =
    r#"identifier "com.gitvolt.desktop" and certificate root = H"a5881f4caa33ed876e1f79490e6ab8e3ed68c39b""#;
/// The binary's first argument in its receiving mode (`receive_tokens`).
pub const RECEIVE_ARG: &str = "--receive-forge-tokens";
/// How long either side waits for the other.
const TIMEOUT: Duration = Duration::from_secs(20);
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// The generic passwords of one service, as `keyring` keeps them: new ones in the user's default (login)
/// keychain, read, listed and deleted in the user's keychain search list.
pub struct MacKeychain {
    service: String,
}

impl MacKeychain {
    pub fn new(service: &str) -> Self {
        Self { service: service.to_string() }
    }

    fn query(&self) -> ItemSearchOptions {
        let mut o = ItemSearchOptions::new();
        o.class(ItemClass::generic_password()).service(&self.service);
        o
    }
}

fn unavailable(e: security_framework::base::Error) -> BackendError {
    BackendError::Unavailable(redact(&e.to_string()))
}

impl SecretBackend for MacKeychain {
    /// Always a new item (any older one of that name deleted first, which asks nothing), so this
    /// build is its creator and reads it with no prompt.
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError> {
        let keychain = SecKeychain::default().map_err(unavailable)?;
        self.delete(account)?;
        keychain.add_generic_password(&self.service, account, secret.as_bytes()).map_err(unavailable)
    }

    fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
        match find_generic_password(None, &self.service, account) {
            Ok((secret, _)) => String::from_utf8(secret.to_vec())
                .map(Some)
                .map_err(|_| BackendError::Other("the Keychain item isn't text".into())),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(unavailable(e)),
        }
    }

    fn delete(&self, account: &str) -> Result<(), BackendError> {
        let mut o = self.query();
        o.account(account);
        match o.delete() {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(BackendError::Other(redact(&e.to_string()))),
        }
    }
}

impl ListedBackend for MacKeychain {
    fn accounts(&self) -> Result<Vec<String>, BackendError> {
        let mut o = self.query();
        o.load_attributes(true).limit(Limit::All);
        match o.search() {
            Ok(found) => {
                Ok(found.iter().filter_map(|r| r.simplify_dict()).filter_map(|d| d.get("acct").cloned()).collect())
            }
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(Vec::new()),
            Err(e) => Err(unavailable(e)),
        }
    }
}

fn requirement() -> Result<SecRequirement, String> {
    DESIGNATED_REQUIREMENT.parse::<SecRequirement>().map_err(|e| e.to_string())
}

/// Whether this running build is GitVolt's (signed with its certificate): a local ad-hoc build hands
/// nothing over, and nothing would take it.
pub fn this_build_is_gitvolt() -> bool {
    let (Ok(code), Ok(req)) = (SecCode::for_self(Flags::NONE), requirement()) else { return false };
    code.check_validity(Flags::NONE, &req).is_ok()
}

/// `bundle` on disk is GitVolt's, whole and unmodified.
pub fn bundle_is_gitvolt(bundle: &Path) -> Result<(), String> {
    let url = CFURL::from_path(bundle, true).ok_or("not a path")?;
    let code = SecStaticCode::from_path(&url, Flags::NONE).map_err(|e| e.to_string())?;
    let flags = Flags::CHECK_ALL_ARCHITECTURES | Flags::CHECK_NESTED_CODE | Flags::STRICT_VALIDATE;
    code.check_validity(flags, &requirement()?).map_err(|e| e.to_string())
}

fn guest_is_gitvolt(attrs: &GuestAttributes) -> Result<(), String> {
    let code = SecCode::copy_guest_with_attribues(None, attrs, Flags::NONE).map_err(|e| e.to_string())?;
    code.check_validity(Flags::NONE, &requirement()?).map_err(|e| e.to_string())
}

/// The running process `pid` is GitVolt's. Only for a child not yet waited for, whose pid stays its own.
pub fn process_is_gitvolt(pid: i32) -> Result<(), String> {
    let mut attrs = GuestAttributes::new();
    attrs.set_pid(pid);
    guest_is_gitvolt(&attrs)
}

/// The process at the other end of the Unix socket `fd` is GitVolt's, by its audit token (which names
/// one process, never a later one with the same pid).
pub fn peer_is_gitvolt(fd: RawFd) -> Result<(), String> {
    let mut token = [0u8; 32];
    let mut len = token.len() as libc::socklen_t;
    // SAFETY: `token` is writable for `len` bytes, and getsockopt writes at most that.
    let r =
        unsafe { libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &mut len) };
    if r != 0 {
        return Err(format!("no peer to check: {}", std::io::Error::last_os_error()));
    }
    if len as usize != token.len() {
        return Err("the peer's audit token isn't one".into());
    }
    let data = CFData::from_buffer(&token);
    let mut attrs = GuestAttributes::new();
    attrs.set_audit_token(data.as_concrete_TypeRef());
    guest_is_gitvolt(&attrs)
}

/// A `.dmg` update's step before the swap (core's `UpdateConfig::before_swap`), with the new bundle
/// staged beside the running one (whose bundle is still the one it runs from, which the receiver checks
/// it by): the tokens handed to the staged binary, which saves them as its own item. What it returns
/// runs after the swap: installed, this build's item goes; not, the new build's. Logged, never with a
/// token. Skipped, with the reason logged, when this build or the new one isn't GitVolt's, or the
/// tokens can't be read without a prompt: the new build then asks once at launch.
pub fn hand_off_before_swap(item: &Arc<OneItem<MacKeychain>>, staged: &Path) -> Box<dyn FnOnce(bool) + Send> {
    match hand_off(item, staged) {
        Ok(Some(sent)) => {
            tracing::info!("handed {} forge token(s) to the new build", sent.tokens);
            let item = item.clone();
            Box::new(move |installed| {
                if !installed {
                    tracing::info!("the update didn't install: the new build's copy of the forge tokens is deleted");
                }
                item.finish_hand_off(sent.generation, installed);
            })
        }
        Ok(None) => {
            tracing::info!("no forge tokens to hand to the new build");
            Box::new(|_| {})
        }
        Err(e) => {
            tracing::warn!("the forge tokens weren't handed to the new build, which will ask for them: {e}");
            Box::new(|_| {})
        }
    }
}

fn hand_off(item: &OneItem<MacKeychain>, bundle: &Path) -> Result<Option<HandedOff>, String> {
    if !this_build_is_gitvolt() {
        return Err("this build isn't signed as GitVolt".into());
    }
    bundle_is_gitvolt(bundle).map_err(|e| format!("the new bundle isn't GitVolt's: {e}"))?;
    let exe = bundle.join("Contents/MacOS/GitVolt");
    // The whole process's, for these few seconds: a read that would ask fails instead.
    let _quiet = SecKeychain::disable_user_interaction().map_err(|e| e.to_string())?;
    item.hand_off(|generation, tokens| send_to(&exe, generation, tokens))
}

fn send_to(exe: &Path, generation: u64, tokens: &BTreeMap<String, String>) -> Result<(), String> {
    let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
    let (mut ours, theirs) = UnixStream::pair().map_err(|e| io("no socket pair", e))?;
    let theirs = OwnedFd::from(theirs);
    let input = theirs.try_clone().map_err(|e| io("no socket pair", e))?;
    let mut child = Command::new(exe)
        .arg(RECEIVE_ARG)
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(theirs))
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| io("the new build didn't start", e))?;
    let pid = child.id() as i32;
    let sent = ours
        .set_read_timeout(Some(TIMEOUT))
        .and_then(|()| ours.set_write_timeout(Some(TIMEOUT)))
        .map_err(|e| io("no socket timeout", e))
        .and_then(|()| handoff::send(&mut ours, generation, tokens, || process_is_gitvolt(pid)));
    drop(ours);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    sent
}

/// The new build's receiving mode (`RECEIVE_ARG`, first thing in `main`, before the single-instance
/// check): its standard input and output are a socket to the old build, whose process must be GitVolt's.
/// The tokens are saved as `service`'s item of the generation the old build names. Keychain interaction
/// stays off. The exit code: 0 once saved.
pub fn receive_tokens(service: &str) -> i32 {
    match receive(service) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("GitVolt: the forge tokens weren't received: {e}");
            1
        }
    }
}

fn receive(service: &str) -> Result<usize, String> {
    let _quiet = SecKeychain::disable_user_interaction().map_err(|e| e.to_string())?;
    let fd = std::io::stdin().as_fd().try_clone_to_owned().map_err(|e| e.to_string())?;
    let mut stream = UnixStream::from(fd);
    // Also fails when standard input isn't a socket.
    stream.set_read_timeout(Some(TIMEOUT)).map_err(|e| format!("standard input isn't the old build's socket: {e}"))?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    let raw = stream.as_raw_fd();
    let keychain = MacKeychain::new(service);
    handoff::receive(
        &mut stream,
        || peer_is_gitvolt(raw),
        |generation, tokens| {
            keychain.set(&item_name(generation), &encode(&tokens)).map_err(|e| format!("not saved: {}", e.reason()))
        },
    )
}

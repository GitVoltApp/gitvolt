//! Where forge tokens live:
//! - the system keyring, service `gitvolt`: on Linux the Secret Service (libsecret's D-Bus API,
//!   through `keyring`) and on Windows the Credential Manager, an item per account
//!   `<profile-id>/<host>`; on macOS one Keychain item for them all (`one_item`, `macos`);
//! - when there's none, `~/.local/share/gitvolt/forge-tokens`: file 0600, directory 0700, always
//!   written through a 0600 temp file and a rename. Settings › Accounts warns about these.
//!
//! Never session-only. Every method blocks: `Api` calls them on the blocking pool. Nothing here
//! logs, prints or formats a token: errors name the host, and `Debug` names the file only.

use gitvolt_core::error::GbError;
use gitvolt_core::forge::{AccountKey, KEYRING_SERVICE, TokenStorage, TokenStore};
use gitvolt_core::platform::fs as pfs;
use gitvolt_core::redact::{Secret, redact};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The directory's owner must be us: a directory someone else owns could swap files under us.
/// (Windows: see `gitvolt_core::platform::fs::owned_by_me`.)
fn check_owner(dir: &Path, owned_by_me: bool) -> Result<(), GbError> {
    if !owned_by_me {
        return Err(GbError::other(format!("{} isn't owned by you, so tokens won't be kept in it", dir.display())));
    }
    Ok(())
}

fn io_err(verb: &str, path: &Path, e: std::io::Error) -> GbError {
    GbError::other(format!("Couldn't {verb} {}: {e}", path.display()))
}

/// The token file's directory: created 0700, owned by us, and tightened to 0700 if it's looser.
fn private_dir(dir: &Path) -> Result<(), GbError> {
    let fail = |e| io_err("prepare", dir, e);
    pfs::private_dir_builder(std::fs::DirBuilder::new().recursive(true)).create(dir).map_err(fail)?;
    let meta = std::fs::metadata(dir).map_err(fail)?;
    check_owner(dir, pfs::owned_by_me(&meta))?;
    if pfs::mode(&meta) & 0o777 != 0o700 {
        pfs::set_mode(dir, 0o700).map_err(fail)?;
    }
    Ok(())
}

#[derive(Debug)]
pub enum BackendError {
    /// No Secret Service (no session bus, no daemon, a locked or refused collection).
    Unavailable(String),
    Other(String),
}

impl BackendError {
    /// What went wrong (redacted; never a token).
    pub fn reason(&self) -> &str {
        match self {
            Self::Unavailable(r) | Self::Other(r) => r,
        }
    }
}

/// A secret store by account name (the Secret Service; tests' fakes).
pub trait SecretBackend: Send + Sync {
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError>;
    fn get(&self, account: &str) -> Result<Option<String>, BackendError>;
    fn delete(&self, account: &str) -> Result<(), BackendError>;
}

/// One store shared: the app keeps the macOS item for the update's hand-off and the launch's read.
impl<T: SecretBackend + ?Sized> SecretBackend for std::sync::Arc<T> {
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError> {
        (**self).set(account, secret)
    }
    fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
        (**self).get(account)
    }
    fn delete(&self, account: &str) -> Result<(), BackendError> {
        (**self).delete(account)
    }
}

/// The system keyring (keyring 4's v1 API: the Secret Service on Linux), entries of one service.
/// Never used by tests.
pub struct KeyringBackend {
    service: &'static str,
}

impl KeyringBackend {
    pub fn new(service: &'static str) -> Self {
        Self { service }
    }

    fn entry(&self, account: &str) -> Result<keyring::Entry, BackendError> {
        keyring::Entry::new(self.service, account).map_err(|e| BackendError::Unavailable(redact(&e.to_string())))
    }
}

impl SecretBackend for KeyringBackend {
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError> {
        self.entry(account)?.set_password(secret).map_err(|e| BackendError::Unavailable(redact(&e.to_string())))
    }
    fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
        match self.entry(account)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(BackendError::Unavailable(redact(&e.to_string()))),
        }
    }
    fn delete(&self, account: &str) -> Result<(), BackendError> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(BackendError::Other(redact(&e.to_string()))),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct TokenFile {
    version: u32,
    tokens: BTreeMap<String, String>,
}

/// The fallback file. Its lock serializes this process's read-modify-write cycles.
pub struct FileTokenStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl std::fmt::Debug for FileTokenStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileTokenStore").field("path", &self.path).finish()
    }
}

impl FileTokenStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, lock: Mutex::new(()) }
    }

    /// Harness reset: no tokens at all.
    pub fn clear(&self) {
        let _g = self.lock.lock().expect("token file lock poisoned");
        let _ = std::fs::remove_file(&self.path);
    }

    fn read(&self) -> Result<TokenFile, GbError> {
        let fail = |e| io_err("read", &self.path, e);
        match std::fs::symlink_metadata(&self.path) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(GbError::other(format!(
                    "{} is a symbolic link, so it won't be used for tokens",
                    self.path.display()
                )));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(TokenFile { version: 1, tokens: BTreeMap::new() });
            }
            Err(e) => return Err(fail(e)),
        }
        let bytes = std::fs::read(&self.path).map_err(fail)?;
        // An older or hand-made copy readable by others is tightened before use.
        if pfs::mode(&std::fs::metadata(&self.path).map_err(fail)?) & 0o077 != 0 {
            pfs::set_mode(&self.path, 0o600).map_err(fail)?;
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| GbError::other(format!("{} isn't a token file that can be read", self.path.display())))
    }

    /// Unique O_EXCL 0600 temp file in the same directory, renamed over the token file.
    fn write(&self, dir: &Path, file: &TokenFile) -> Result<(), GbError> {
        let fail = |e| io_err("write", &self.path, e);
        let json = serde_json::to_vec(file).map_err(|e| GbError::other(format!("token file: {e}")))?;
        let mut tmp = pfs::private_temp(tempfile::Builder::new().prefix(".forge-tokens.").suffix(".tmp"))
            .tempfile_in(dir)
            .map_err(fail)?;
        tmp.write_all(&json).map_err(fail)?;
        tmp.as_file().sync_all().map_err(fail)?;
        tmp.persist(&self.path).map_err(|e| fail(e.error))?;
        // The rename itself must survive a crash.
        pfs::sync_dir(dir).map_err(fail)
    }

    fn update(&self, f: impl FnOnce(&mut TokenFile)) -> Result<(), GbError> {
        let _g = self.lock.lock().expect("token file lock poisoned");
        let dir = self.path.parent().ok_or_else(|| GbError::other("the token file has no directory"))?;
        private_dir(dir)?;
        // Another process (a second app instance) is held off by a sidecar flock.
        let lock_path = self.path.with_extension("lock");
        // A planted symlink (or a FIFO, which would block the open) is refused, never followed.
        let lock_file =
            pfs::no_follow(pfs::private_file(std::fs::OpenOptions::new().create(true).truncate(false).write(true)))
                .open(&lock_path)
                .map_err(|e| io_err("open", &lock_path, e))?;
        // `flock` (`LockFileEx` on Windows), released when the file closes.
        lock_file.lock().map_err(|e| io_err("lock", &lock_path, e))?;
        let _flock = lock_file;
        let mut file = self.read()?;
        file.version = 1;
        f(&mut file);
        if file.tokens.is_empty() {
            match std::fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(io_err("remove", &self.path, e)),
            }
        } else {
            self.write(dir, &file)
        }
    }
}

impl TokenStore for FileTokenStore {
    fn put(&self, key: &AccountKey, token: &Secret) -> Result<TokenStorage, GbError> {
        self.update(|f| {
            f.tokens.insert(key.keyring_account(), token.expose().to_string());
        })?;
        Ok(TokenStorage::File)
    }

    fn get(&self, key: &AccountKey, _storage: TokenStorage) -> Result<Option<Secret>, GbError> {
        let _g = self.lock.lock().expect("token file lock poisoned");
        Ok(self.read()?.tokens.get(&key.keyring_account()).map(|t| Secret::new(t.clone())))
    }

    fn delete(&self, key: &AccountKey) -> Result<(), GbError> {
        self.update(|f| {
            f.tokens.remove(&key.keyring_account());
        })
    }
}

/// The app's store: the keyring when it takes the token, else the file (and Settings warns).
pub struct SystemTokenStore {
    keyring: Option<Box<dyn SecretBackend>>,
    file: FileTokenStore,
}

impl SystemTokenStore {
    pub fn new(keyring: Option<Box<dyn SecretBackend>>, file: FileTokenStore) -> Self {
        Self { keyring, file }
    }

    /// The Secret Service, with `file_path` (`<data dir>/forge-tokens`) as the fallback.
    pub fn system(file_path: PathBuf) -> Self {
        Self::new(Some(Box::new(KeyringBackend::new(KEYRING_SERVICE))), FileTokenStore::new(file_path))
    }
}

impl TokenStore for SystemTokenStore {
    fn put(&self, key: &AccountKey, token: &Secret) -> Result<TokenStorage, GbError> {
        if let Some(k) = &self.keyring {
            match k.set(&key.keyring_account(), token.expose()) {
                Ok(()) => {
                    // A copy from a time the keyring was away goes: one place per token.
                    if let Err(e) = self.file.delete(key) {
                        tracing::warn!(
                            "forge token for {} saved to the keyring, but the old file copy wasn't removed: {}",
                            key.host,
                            e.message
                        );
                    }
                    return Ok(TokenStorage::Keyring);
                }
                Err(e) => tracing::warn!(
                    "forge token for {} goes to the file: the system keyring refused it ({})",
                    key.host,
                    e.reason()
                ),
            }
        }
        self.file.put(key, token)
    }

    fn get(&self, key: &AccountKey, storage: TokenStorage) -> Result<Option<Secret>, GbError> {
        match storage {
            // A token moved to the keyring whose account record still says File (the profile
            // write failed after the move) is found there.
            TokenStorage::File => match self.file.get(key, storage)? {
                Some(t) => Ok(Some(t)),
                None => {
                    let Some(k) = &self.keyring else { return Ok(None) };
                    Ok(k.get(&key.keyring_account()).ok().flatten().map(Secret::new))
                }
            },
            TokenStorage::Keyring => {
                let k = self.keyring.as_ref().ok_or_else(|| {
                    GbError::other(format!(
                        "Couldn't read the token for {} from the system keyring: this build has none",
                        key.host
                    ))
                })?;
                match k.get(&key.keyring_account()) {
                    Ok(t) => Ok(t.map(Secret::new)),
                    Err(e) => Err(GbError::other(format!(
                        "Couldn't read the token for {} from the system keyring: {}",
                        key.host,
                        e.reason()
                    ))),
                }
            }
        }
    }

    fn delete(&self, key: &AccountKey) -> Result<(), GbError> {
        let mut refused = None;
        if let Some(k) = &self.keyring {
            match k.delete(&key.keyring_account()) {
                Ok(()) => {}
                // No store at all: nothing is kept there.
                Err(BackendError::Unavailable(r)) => {
                    tracing::warn!("forge token for {} not deleted from the keyring: {}", key.host, r)
                }
                Err(BackendError::Other(r)) => refused = Some(r),
            }
        }
        self.file.delete(key)?;
        match refused {
            Some(r) => {
                Err(GbError::other(format!("Couldn't delete the token for {} from the system keyring: {r}", key.host)))
            }
            None => Ok(()),
        }
    }

    fn migrate_to_keyring(&self, key: &AccountKey) -> Result<Option<TokenStorage>, GbError> {
        let Some(k) = &self.keyring else { return Ok(None) };
        let Some(token) = self.file.get(key, TokenStorage::File)? else {
            // Already moved, but the record still says File (the app stopped between the file
            // delete and the profile flush): the record heals.
            let moved = k.get(&key.keyring_account()).ok().flatten().is_some();
            return Ok(moved.then_some(TokenStorage::Keyring));
        };
        k.set(&key.keyring_account(), token.expose()).map_err(|e| {
            GbError::other(format!("Couldn't move the token for {} to the system keyring: {}", key.host, e.reason()))
        })?;
        // The keyring has it: one place per token. A copy left behind is still found by `get`
        // and goes with `delete`.
        if let Err(e) = self.file.delete(key) {
            tracing::warn!(
                "forge token for {} moved to the keyring, but the file copy wasn't removed: {}",
                key.host,
                e.message
            );
        }
        Ok(Some(TokenStorage::Keyring))
    }
}

pub mod handoff;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod one_item;

#[cfg(test)]
mod tests;

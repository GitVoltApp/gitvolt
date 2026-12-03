use super::*;
use std::collections::HashMap;
use std::sync::Arc;

const TOKEN: &str = "glpat-FAKE-test-token";

fn key(host: &str) -> AccountKey {
    AccountKey { profile: "default".into(), host: host.into(), id: String::new() }
}

fn mode(p: &std::path::Path) -> u32 {
    gitvolt_core::platform::fs::mode(&std::fs::metadata(p).unwrap()) & 0o777
}

/// The mode, on Unix (Windows has none: the file is private by the profile's ACL).
macro_rules! assert_mode {
    ($p:expr, $m:expr $(, $msg:expr)?) => {
        if cfg!(unix) {
            assert_eq!(mode($p), $m $(, $msg)?);
        }
    };
}

/// A Secret Service in memory, or none at all (`up: false`).
#[derive(Default)]
struct FakeKeyring {
    up: bool,
    map: Mutex<HashMap<String, String>>,
}
impl SecretBackend for FakeKeyring {
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError> {
        if !self.up {
            return Err(BackendError::Unavailable("no Secret Service on the session bus".into()));
        }
        self.map.lock().unwrap().insert(account.into(), secret.into());
        Ok(())
    }
    fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
        if !self.up {
            return Err(BackendError::Unavailable("no Secret Service on the session bus".into()));
        }
        Ok(self.map.lock().unwrap().get(account).cloned())
    }
    fn delete(&self, account: &str) -> Result<(), BackendError> {
        if !self.up {
            return Err(BackendError::Unavailable("no Secret Service on the session bus".into()));
        }
        self.map.lock().unwrap().remove(account);
        Ok(())
    }
}

#[test]
fn the_file_store_round_trips_owner_only() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("share").join("gitvolt").join("forge-tokens");
    let store = FileTokenStore::new(path.clone());
    assert_eq!(store.put(&key("gitlab.example.com"), &Secret::new(TOKEN)).unwrap(), TokenStorage::File);
    assert_eq!(
        store.get(&key("gitlab.example.com"), TokenStorage::File).unwrap().map(|s| s.expose().to_string()).as_deref(),
        Some(TOKEN)
    );
    assert_mode!(&path, 0o600);
    assert_mode!(path.parent().unwrap(), 0o700);
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["tokens"]["default/gitlab.example.com"], TOKEN);
    let mut leftovers: Vec<_> =
        std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    leftovers.sort();
    assert_eq!(
        leftovers,
        vec![std::ffi::OsString::from("forge-tokens"), std::ffi::OsString::from("forge-tokens.lock")],
        "no temp file left"
    );
}

#[test]
fn two_accounts_on_one_host_keep_two_tokens() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("forge-tokens");
    let store = FileTokenStore::new(path.clone());
    let first = key("gitlab.example.com");
    let second = AccountKey { id: "gitlab.example.com#8".into(), ..first.clone() };
    store.put(&first, &Secret::new("one")).unwrap();
    store.put(&second, &Secret::new("two")).unwrap();
    assert_eq!(store.get(&first, TokenStorage::File).unwrap().unwrap().expose(), "one");
    assert_eq!(store.get(&second, TokenStorage::File).unwrap().unwrap().expose(), "two");
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["tokens"]["default/gitlab.example.com"], "one");
    assert_eq!(json["tokens"]["default/gitlab.example.com#8"], "two");
    store.delete(&second).unwrap();
    assert!(store.get(&second, TokenStorage::File).unwrap().is_none());
    assert_eq!(store.get(&first, TokenStorage::File).unwrap().unwrap().expose(), "one");
}

#[test]
fn the_file_store_tightens_a_world_readable_file_and_deletes_one_account() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("forge-tokens");
    let store = FileTokenStore::new(path.clone());
    store.put(&key("a.example.com"), &Secret::new("one")).unwrap();
    store.put(&key("b.example.com"), &Secret::new("two")).unwrap();
    gitvolt_core::platform::fs::set_mode(&path, 0o644).unwrap();
    assert!(store.get(&key("a.example.com"), TokenStorage::File).unwrap().is_some());
    assert_mode!(&path, 0o600, "reading tightens it");
    store.delete(&key("a.example.com")).unwrap();
    assert!(store.get(&key("a.example.com"), TokenStorage::File).unwrap().is_none());
    assert_eq!(store.get(&key("b.example.com"), TokenStorage::File).unwrap().unwrap().expose(), "two");
    store.clear();
    assert!(!path.exists());
}

#[test]
fn the_keyring_is_preferred_and_the_file_stays_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("forge-tokens");
    let store = SystemTokenStore::new(
        Some(Box::new(FakeKeyring { up: true, ..Default::default() })),
        FileTokenStore::new(path.clone()),
    );
    assert_eq!(store.put(&key("gitlab.example.com"), &Secret::new(TOKEN)).unwrap(), TokenStorage::Keyring);
    assert_eq!(store.get(&key("gitlab.example.com"), TokenStorage::Keyring).unwrap().unwrap().expose(), TOKEN);
    assert!(!path.exists());
}

#[test]
fn no_secret_service_falls_back_to_the_owner_only_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("gitvolt").join("forge-tokens");
    let store = SystemTokenStore::new(Some(Box::new(FakeKeyring::default())), FileTokenStore::new(path.clone()));
    assert_eq!(store.put(&key("gitlab.example.com"), &Secret::new(TOKEN)).unwrap(), TokenStorage::File);
    assert_mode!(&path, 0o600);
    assert_mode!(path.parent().unwrap(), 0o700);
    assert_eq!(store.get(&key("gitlab.example.com"), TokenStorage::File).unwrap().unwrap().expose(), TOKEN);
    // No keyring backend at all (a build or platform without one): the same.
    let bare = SystemTokenStore::new(None, FileTokenStore::new(tmp.path().join("other")));
    assert_eq!(bare.put(&key("h"), &Secret::new("x")).unwrap(), TokenStorage::File);
}

#[test]
fn saving_to_the_keyring_removes_an_older_file_copy_and_delete_clears_both() {
    let tmp = tempfile::tempdir().unwrap();
    let file = FileTokenStore::new(tmp.path().join("forge-tokens"));
    file.put(&key("gitlab.example.com"), &Secret::new("old")).unwrap();
    let store = SystemTokenStore::new(
        Some(Box::new(FakeKeyring { up: true, ..Default::default() })),
        FileTokenStore::new(tmp.path().join("forge-tokens")),
    );
    store.put(&key("gitlab.example.com"), &Secret::new(TOKEN)).unwrap();
    assert!(file.get(&key("gitlab.example.com"), TokenStorage::File).unwrap().is_none(), "the file copy is gone");
    store.delete(&key("gitlab.example.com")).unwrap();
    assert!(store.get(&key("gitlab.example.com"), TokenStorage::Keyring).unwrap().is_none());
}

#[test]
fn reading_from_an_unavailable_keyring_is_an_error_that_names_no_token() {
    let tmp = tempfile::tempdir().unwrap();
    let store =
        SystemTokenStore::new(Some(Box::new(FakeKeyring::default())), FileTokenStore::new(tmp.path().join("t")));
    let e = store.get(&key("gitlab.example.com"), TokenStorage::Keyring).unwrap_err();
    assert_eq!(
        e.message,
        "Couldn't read the token for gitlab.example.com from the system keyring: no Secret Service on the session bus"
    );
    assert_eq!(
        format!("{:?}", FileTokenStore::new(tmp.path().join("t"))),
        format!("FileTokenStore {{ path: {:?} }}", tmp.path().join("t"))
    );
}

/// A keyring that comes up later (`up` flips), as at a restart with GNOME Keyring started.
#[derive(Default, Clone)]
struct LateKeyring {
    up: Arc<std::sync::atomic::AtomicBool>,
    map: Arc<Mutex<HashMap<String, String>>>,
}
impl SecretBackend for LateKeyring {
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError> {
        if !self.up.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(BackendError::Unavailable("no Secret Service on the session bus".into()));
        }
        self.map.lock().unwrap().insert(account.into(), secret.into());
        Ok(())
    }
    fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
        if !self.up.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(BackendError::Unavailable("no Secret Service on the session bus".into()));
        }
        Ok(self.map.lock().unwrap().get(account).cloned())
    }
    fn delete(&self, account: &str) -> Result<(), BackendError> {
        self.map.lock().unwrap().remove(account);
        Ok(())
    }
}

#[test]
fn a_file_token_moves_to_the_keyring_once_it_comes_up() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("forge-tokens");
    let keyring = LateKeyring::default();
    let store = SystemTokenStore::new(Some(Box::new(keyring.clone())), FileTokenStore::new(path.clone()));
    let k = key("gitlab.example.com");
    assert_eq!(store.put(&k, &Secret::new(TOKEN)).unwrap(), TokenStorage::File);
    let e = store.migrate_to_keyring(&k).unwrap_err();
    assert_eq!(
        e.message,
        "Couldn't move the token for gitlab.example.com to the system keyring: no Secret Service on the session bus"
    );
    assert_eq!(
        store.get(&k, TokenStorage::File).unwrap().unwrap().expose(),
        TOKEN,
        "a failed move keeps the file copy"
    );
    keyring.up.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(store.migrate_to_keyring(&k).unwrap(), Some(TokenStorage::Keyring));
    assert_eq!(keyring.map.lock().unwrap().get("default/gitlab.example.com").map(String::as_str), Some(TOKEN));
    assert!(!path.exists() || !std::fs::read_to_string(&path).unwrap().contains(TOKEN), "the file no longer holds it");
    assert_eq!(store.get(&k, TokenStorage::Keyring).unwrap().unwrap().expose(), TOKEN);
    assert_eq!(
        store.get(&k, TokenStorage::File).unwrap().unwrap().expose(),
        TOKEN,
        "a record still saying File finds it in the keyring"
    );
    assert_eq!(
        store.migrate_to_keyring(&k).unwrap(),
        Some(TokenStorage::Keyring),
        "already moved: a record still saying File heals"
    );
    store.delete(&k).unwrap();
    assert_eq!(store.migrate_to_keyring(&k).unwrap(), None, "no token anywhere: nothing to move");
    let fileonly = FileTokenStore::new(tmp.path().join("other"));
    fileonly.put(&k, &Secret::new("x")).unwrap();
    assert_eq!(fileonly.migrate_to_keyring(&k).unwrap(), None, "a file-only store has nowhere to move it");
}

#[test]
fn a_crash_after_the_move_still_heals_a_record_saying_file() {
    let tmp = tempfile::tempdir().unwrap();
    let keyring = LateKeyring::default();
    keyring.up.store(true, std::sync::atomic::Ordering::SeqCst);
    // The move ran (keyring has it, the file doesn't); the profile still says File.
    keyring.map.lock().unwrap().insert("default/gitlab.example.com".into(), TOKEN.into());
    let store = SystemTokenStore::new(Some(Box::new(keyring)), FileTokenStore::new(tmp.path().join("forge-tokens")));
    let k = key("gitlab.example.com");
    assert_eq!(store.migrate_to_keyring(&k).unwrap(), Some(TokenStorage::Keyring));
    assert_eq!(
        store.migrate_to_keyring(&key("other.example.com")).unwrap(),
        None,
        "a token in neither place isn't moved"
    );
}

#[test]
fn a_loose_directory_is_tightened_and_a_foreign_one_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("d");
    std::fs::create_dir(&dir).unwrap();
    gitvolt_core::platform::fs::set_mode(&dir, 0o777).unwrap();
    let path = dir.join("forge-tokens");
    FileTokenStore::new(path.clone()).put(&key("h"), &Secret::new("x")).unwrap();
    assert_mode!(&dir, 0o700);
    assert_mode!(&path, 0o600);
    assert!(check_owner(&dir, false).is_err());
    assert!(check_owner(&dir, true).is_ok());
}

#[cfg(unix)] // symlinks (Windows: privileges)
#[test]
fn a_planted_symlink_is_never_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let victim = tmp.path().join("victim");
    std::fs::write(&victim, "keep").unwrap();
    let dir = tmp.path().join("d");
    std::fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink(&victim, dir.join(format!(".forge-tokens.{}.tmp", std::process::id()))).unwrap();
    let path = dir.join("forge-tokens");
    let store = FileTokenStore::new(path.clone());
    store.put(&key("h"), &Secret::new("x")).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    // A symlinked token file is refused outright.
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&victim, &path).unwrap();
    assert!(store.get(&key("h"), TokenStorage::File).is_err());
    assert!(store.put(&key("h"), &Secret::new("y")).is_err());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
}

struct Refusing(bool);
impl SecretBackend for Refusing {
    fn set(&self, _: &str, _: &str) -> Result<(), BackendError> {
        Ok(())
    }
    fn get(&self, _: &str) -> Result<Option<String>, BackendError> {
        Ok(None)
    }
    fn delete(&self, _: &str) -> Result<(), BackendError> {
        Err(if self.0 {
            BackendError::Other("access denied".into())
        } else {
            BackendError::Unavailable("no bus".into())
        })
    }
}

#[test]
fn a_refused_keyring_delete_is_an_error_but_an_absent_one_is_not() {
    let tmp = tempfile::tempdir().unwrap();
    let refused = SystemTokenStore::new(Some(Box::new(Refusing(true))), FileTokenStore::new(tmp.path().join("t")));
    let e = refused.delete(&key("h")).unwrap_err();
    assert_eq!(e.message, "Couldn't delete the token for h from the system keyring: access denied");
    let absent = SystemTokenStore::new(Some(Box::new(Refusing(false))), FileTokenStore::new(tmp.path().join("t")));
    absent.delete(&key("h")).unwrap();
}

#[cfg(unix)] // symlinks (Windows: privileges)
#[test]
fn a_failed_file_cleanup_after_a_keyring_save_still_reports_the_keyring() {
    let tmp = tempfile::tempdir().unwrap();
    let victim = tmp.path().join("v");
    std::fs::write(&victim, "").unwrap();
    let path = tmp.path().join("forge-tokens");
    std::os::unix::fs::symlink(&victim, &path).unwrap(); // makes the file store's delete fail
    let store = SystemTokenStore::new(
        Some(Box::new(FakeKeyring { up: true, ..Default::default() })),
        FileTokenStore::new(path),
    );
    assert_eq!(store.put(&key("h"), &Secret::new("x")).unwrap(), TokenStorage::Keyring);
}

#[test]
fn two_stores_on_one_file_keep_both_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("d").join("forge-tokens");
    let hs: Vec<_> = (0..2)
        .map(|t| {
            let path = path.clone();
            std::thread::spawn(move || {
                let s = FileTokenStore::new(path);
                for i in 0..15 {
                    s.put(&key(&format!("h{t}-{i}")), &Secret::new("x")).unwrap();
                }
            })
        })
        .collect();
    hs.into_iter().for_each(|h| h.join().unwrap());
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["tokens"].as_object().unwrap().len(), 30);
}

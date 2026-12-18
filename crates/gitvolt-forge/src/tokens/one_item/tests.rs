use super::*;
use std::collections::BTreeSet;

const T1: &str = "glpat-FAKE-one-item-token";
const T2: &str = "ghp_FAKEoneitemtoken0000000000000000000";
const T3: &str = "fj-FAKE-one-item-third";

/// A Keychain in memory: its items, which of them this build may not read without a prompt (`locked`),
/// and every set and delete in order.
#[derive(Default)]
struct FakeKeychain {
    items: Mutex<BTreeMap<String, String>>,
    locked: Mutex<BTreeSet<String>>,
    log: Mutex<Vec<String>>,
    refuse_writes: std::sync::atomic::AtomicBool,
}

impl FakeKeychain {
    fn with(items: &[(&str, &str)]) -> Self {
        let k = Self::default();
        k.items.lock().unwrap().extend(items.iter().map(|(a, s)| (a.to_string(), s.to_string())));
        k
    }
    fn lock_item(&self, account: &str) {
        self.locked.lock().unwrap().insert(account.into());
    }
    fn item(&self, account: &str) -> Option<String> {
        self.items.lock().unwrap().get(account).cloned()
    }
    fn names(&self) -> Vec<String> {
        self.items.lock().unwrap().keys().cloned().collect()
    }
    fn tokens_in(&self, account: &str) -> BTreeMap<String, String> {
        decode(&self.item(account).expect("the item")).expect("GitVolt's tokens")
    }
    fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

impl SecretBackend for FakeKeychain {
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError> {
        if self.refuse_writes.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(BackendError::Unavailable("the keychain is locked".into()));
        }
        self.log.lock().unwrap().push(format!("set {account}"));
        // A new item is this build's own.
        self.locked.lock().unwrap().remove(account);
        self.items.lock().unwrap().insert(account.into(), secret.into());
        Ok(())
    }
    fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
        if self.locked.lock().unwrap().contains(account) && self.items.lock().unwrap().contains_key(account) {
            return Err(BackendError::Unavailable("User interaction is not allowed.".into()));
        }
        Ok(self.item(account))
    }
    fn delete(&self, account: &str) -> Result<(), BackendError> {
        if self.items.lock().unwrap().remove(account).is_some() {
            self.log.lock().unwrap().push(format!("delete {account}"));
        }
        Ok(())
    }
}

impl ListedBackend for FakeKeychain {
    fn accounts(&self) -> Result<Vec<String>, BackendError> {
        Ok(self.names())
    }
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(a, t)| (a.to_string(), t.to_string())).collect()
}

#[test]
fn the_item_s_secret_round_trips_and_only_its_own_names_are_items() {
    let tokens = map(&[("default/gitlab.example.com", T1), ("work/github.com#42", T2)]);
    let secret = encode(&tokens);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&secret).unwrap(),
        serde_json::json!({"version": 1, "tokens": {"default/gitlab.example.com": T1, "work/github.com#42": T2}})
    );
    assert_eq!(decode(&secret), Some(tokens));
    assert_eq!(decode(r#"{"version":2,"tokens":{}}"#), None, "a format this build doesn't know");
    assert_eq!(decode("not json"), None);
    assert_eq!(item_name(7), ":tokens.7");
    assert_eq!(generation_of(":tokens.7"), Some(7));
    for not in [":tokens.", ":tokens.07", ":tokens.7a", ":tokens.-1", "default/:tokens.1", "default/gitlab.example.com"]
    {
        assert_eq!(generation_of(not), None, "{not}");
    }
}

#[test]
fn the_first_launch_copies_the_per_account_items_in_and_leaves_them() {
    let k =
        FakeKeychain::with(&[("default/gitlab.example.com", T1), ("work/github.com#42", T2), ("default/:proxy", T3)]);
    let one = OneItem::new(k);
    let legacy = ["default/gitlab.example.com", "work/github.com#42", "default/:proxy", "default/forgejo.example.com"]
        .map(String::from);
    one.preload(&legacy).unwrap();
    let k = one.backend();
    assert_eq!(k.take_log(), ["set :tokens.0"], "one new item; nothing deleted");
    assert_eq!(
        k.tokens_in(":tokens.0"),
        map(&[("default/:proxy", T3), ("default/gitlab.example.com", T1), ("work/github.com#42", T2)])
    );
    assert_eq!(k.item("default/gitlab.example.com").as_deref(), Some(T1), "a downgrade still finds its items");
    // The reads after it are the memory's: the per-account items aren't asked again.
    k.lock_item("default/gitlab.example.com");
    assert_eq!(one.get("default/gitlab.example.com").unwrap().as_deref(), Some(T1));
    assert_eq!(one.get("default/forgejo.example.com").unwrap(), None);
    one.preload(&legacy).unwrap();
    assert!(one.backend().take_log().is_empty(), "already copied: no write");
}

#[test]
fn the_next_launch_reads_one_item_only() {
    let k = FakeKeychain::with(&[(":tokens.3", &encode(&map(&[("default/gitlab.example.com", T1)])))]);
    k.items.lock().unwrap().insert("default/gitlab.example.com".into(), "an older token".into());
    // Reading a per-account item would ask: it's never read.
    k.lock_item("default/gitlab.example.com");
    let one = OneItem::new(k);
    one.preload(&["default/gitlab.example.com".to_string()]).unwrap();
    assert_eq!(one.get("default/gitlab.example.com").unwrap().as_deref(), Some(T1));
    assert!(one.backend().take_log().is_empty());
}

#[test]
fn a_token_that_cant_be_read_at_launch_stays_in_its_own_item_until_its_account_is_used() {
    let k = FakeKeychain::with(&[("default/gitlab.example.com", T1), ("default/github.com", T2)]);
    k.lock_item("default/github.com");
    let one = OneItem::new(k);
    one.preload(&["default/gitlab.example.com".into(), "default/github.com".into()]).unwrap();
    assert_eq!(one.backend().tokens_in(":tokens.0"), map(&[("default/gitlab.example.com", T1)]));
    // Allowed later (the prompt answered on the account's first use): copied in then.
    one.backend().locked.lock().unwrap().clear();
    assert_eq!(one.get("default/github.com").unwrap().as_deref(), Some(T2));
    let k = one.backend();
    assert_eq!(k.take_log(), ["set :tokens.0", "set :tokens.1", "delete :tokens.0"]);
    assert_eq!(k.tokens_in(":tokens.1"), map(&[("default/github.com", T2), ("default/gitlab.example.com", T1)]));
}

#[test]
fn adding_changing_and_removing_a_token_rewrite_the_item_as_a_new_one() {
    let one = OneItem::new(FakeKeychain::with(&[("default/github.com", "an old token")]));
    one.set("default/gitlab.example.com", T1).unwrap();
    one.set("default/github.com", T2).unwrap();
    one.set("default/github.com", T2).unwrap();
    let k = one.backend();
    assert_eq!(
        k.take_log(),
        ["set :tokens.0", "set :tokens.1", "delete :tokens.0"],
        "each change a new generation, the older one deleted; no change, no write"
    );
    assert_eq!(k.tokens_in(":tokens.1"), map(&[("default/github.com", T2), ("default/gitlab.example.com", T1)]));
    assert_eq!(k.item("default/github.com").as_deref(), Some("an old token"), "a per-account item is never written");

    one.delete("default/github.com").unwrap();
    let k = one.backend();
    assert_eq!(k.take_log(), ["set :tokens.2", "delete :tokens.1", "delete default/github.com"]);
    assert_eq!(k.tokens_in(":tokens.2"), map(&[("default/gitlab.example.com", T1)]));
    assert_eq!(one.get("default/github.com").unwrap(), None, "its own item went with it");

    one.delete("default/gitlab.example.com").unwrap();
    assert_eq!(one.backend().take_log(), ["delete :tokens.2"], "no tokens: no item");
    assert!(one.backend().names().is_empty());
    one.set("default/gitlab.example.com", T1).unwrap();
    assert_eq!(one.backend().take_log(), ["set :tokens.0"]);
}

#[test]
fn a_refused_write_changes_nothing() {
    let one = OneItem::new(FakeKeychain::default());
    one.set("default/gitlab.example.com", T1).unwrap();
    one.backend().refuse_writes.store(true, std::sync::atomic::Ordering::SeqCst);
    let e = one.set("default/github.com", T2).unwrap_err();
    assert!(matches!(e, BackendError::Unavailable(_)), "the store falls back to the file");
    assert_eq!(one.get("default/github.com").unwrap(), None);
    assert_eq!(one.backend().tokens_in(":tokens.0"), map(&[("default/gitlab.example.com", T1)]));
}

#[test]
fn an_item_this_build_may_not_read_is_an_error_and_never_overwritten() {
    let k = FakeKeychain::with(&[(":tokens.4", &encode(&map(&[("default/gitlab.example.com", T1)])))]);
    k.lock_item(":tokens.4");
    let one = OneItem::new(k);
    let e = one.get("default/gitlab.example.com").unwrap_err();
    assert_eq!(e.reason(), "User interaction is not allowed.");
    assert!(!e.reason().contains(T1));
    assert!(one.set("default/github.com", T2).is_err(), "a write would lose the item's tokens");
    assert!(one.preload(&[]).is_err());
    assert_eq!(one.backend().names(), [":tokens.4"]);
    // Allowed after all (the prompt answered): read then.
    one.backend().locked.lock().unwrap().clear();
    assert_eq!(one.get("default/gitlab.example.com").unwrap().as_deref(), Some(T1));
}

#[test]
fn leftovers_go_and_a_newer_item_of_another_build_is_read_before_a_write() {
    let k = FakeKeychain::with(&[
        (":tokens.2", &encode(&map(&[("default/gitlab.example.com", "older")]))),
        (":tokens.5", &encode(&map(&[("default/gitlab.example.com", T1)]))),
        (":tokens.x", "someone else's"),
    ]);
    let one = OneItem::new(k);
    assert_eq!(one.get("default/gitlab.example.com").unwrap().as_deref(), Some(T1), "the highest generation");
    assert_eq!(one.backend().take_log(), ["delete :tokens.2"], "an older one left behind goes");
    // The preview build, sharing the tokens, saved a token meanwhile.
    one.backend()
        .items
        .lock()
        .unwrap()
        .insert(":tokens.6".into(), encode(&map(&[("default/gitlab.example.com", T1), ("work/github.com", T3)])));
    one.set("default/github.com", T2).unwrap();
    let k = one.backend();
    assert_eq!(
        k.tokens_in(":tokens.7"),
        map(&[("default/github.com", T2), ("default/gitlab.example.com", T1), ("work/github.com", T3)])
    );
    assert_eq!(k.names(), [":tokens.7", ":tokens.x"]);
}

/// One with the item `:tokens.3` holding T1, read; and a hand-off of it, the new build saving it as its own.
fn handed_off() -> OneItem<FakeKeychain> {
    let one = OneItem::new(FakeKeychain::with(&[(":tokens.3", &encode(&map(&[("default/gitlab.example.com", T1)])))]));
    one.preload(&[]).unwrap();
    let sent = one
        .hand_off(|generation, tokens| -> Result<(), String> {
            assert_eq!((generation, tokens), (4, &map(&[("default/gitlab.example.com", T1)])));
            one.backend().items.lock().unwrap().insert(item_name(generation), encode(tokens));
            one.backend().lock_item(&item_name(generation));
            Ok(())
        })
        .unwrap();
    assert_eq!(sent, Some(HandedOff { generation: 4, tokens: 1 }));
    assert!(one.backend().take_log().is_empty(), "nothing deleted before the swap");
    one
}

#[test]
fn once_the_update_is_installed_the_new_build_s_item_takes_over() {
    let one = handed_off();
    one.finish_hand_off(4, true);
    let k = one.backend();
    assert_eq!(k.take_log(), ["delete :tokens.3"], "this build's item goes");
    assert_eq!(k.names(), [":tokens.4"]);
    // This build still has them in memory; a later change of its own saves the generation after the new build's
    // (which the new build reads, after a prompt), and the new build's goes.
    assert_eq!(one.get("default/gitlab.example.com").unwrap().as_deref(), Some(T1));
    one.set("default/github.com", T2).unwrap();
    assert_eq!(one.backend().take_log(), ["set :tokens.5", "delete :tokens.4"]);
    assert_eq!(
        one.backend().tokens_in(":tokens.5"),
        map(&[("default/github.com", T2), ("default/gitlab.example.com", T1)])
    );
}

#[test]
fn an_update_that_didnt_install_deletes_the_new_build_s_item() {
    let one = handed_off();
    one.finish_hand_off(4, false);
    assert_eq!(one.backend().take_log(), ["delete :tokens.4"]);
    assert_eq!(one.backend().names(), [":tokens.3"], "this build's stays current");
    one.set("default/github.com", T2).unwrap();
    assert_eq!(one.backend().take_log(), ["set :tokens.4", "delete :tokens.3"]);
}

#[test]
fn a_change_during_the_swap_never_reads_the_new_build_s_item_and_comes_after_it() {
    let one = handed_off();
    // Reading `:tokens.4` would ask: never read.
    one.set("default/github.com", T2).unwrap();
    let k = one.backend();
    assert_eq!(k.take_log(), ["set :tokens.5", "delete :tokens.3"], "the new build's item stays");
    one.finish_hand_off(4, true);
    let k = one.backend();
    assert!(k.take_log().is_empty(), "nothing older left to delete");
    assert_eq!(
        k.names(),
        [":tokens.4", ":tokens.5"],
        "the new build reads the newest, after a prompt, with the change"
    );
    assert_eq!(k.tokens_in(":tokens.5"), map(&[("default/github.com", T2), ("default/gitlab.example.com", T1)]));
}

#[test]
fn a_failed_hand_off_keeps_this_build_s_item() {
    let one = OneItem::new(FakeKeychain::with(&[(":tokens.0", &encode(&map(&[("default/gitlab.example.com", T1)])))]));
    let e = one.hand_off(|_, _| Err("the new build refused them")).unwrap_err();
    assert_eq!(e, "the new build refused them");
    assert!(one.backend().take_log().is_empty());
    assert_eq!(one.backend().names(), [":tokens.0"]);
}

#[test]
fn nothing_is_handed_off_without_tokens_or_when_reading_them_would_ask() {
    let one = OneItem::new(FakeKeychain::default());
    assert_eq!(one.hand_off(|_, _| -> Result<(), ()> { panic!("nothing to send") }), Ok(None));
    let k = FakeKeychain::with(&[(":tokens.0", &encode(&map(&[("default/gitlab.example.com", T1)])))]);
    k.lock_item(":tokens.0");
    let one = OneItem::new(k);
    assert_eq!(one.hand_off(|_, _| -> Result<(), ()> { panic!("never read") }), Ok(None));
    assert_eq!(one.backend().names(), [":tokens.0"]);
}

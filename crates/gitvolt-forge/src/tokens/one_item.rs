//! macOS: every forge token of the user, all profiles, in one Keychain item (#44).
//!
//! An item built without a Team ID trusts the builds in its partition list by cdhash, so each new build
//! is asked before it reads one: with an item per account that was a prompt per account after every
//! update, each on the account's first use. One item makes it one prompt, read at launch
//! ([`OneItem::preload`]), and an in-app update hands the tokens to the new build without any
//! (`handoff`, `macos`).
//!
//! The item: service `gitvolt`, account `:tokens.<generation>` (never a `<profile id>/…` name), its
//! secret `{"version":1,"tokens":{"<profile id>/<host>":"<token>",…}}`. Every write saves the next
//! generation as a new item, which makes this build its creator (so it reads it with no prompt), then
//! deletes the older one, which needs no prompt; the highest generation is the current one. The
//! per-account items earlier builds wrote (`<profile id>/<host>[#<user id>]`) are left as they are,
//! so a downgrade still finds them: a token missing from the item is read from its own item once and
//! copied in. Removing an account deletes its own item too.
//!
//! Linux and Windows keep an item per account (`SystemTokenStore` with the keyring directly): only
//! macOS asks per build, and Windows' Credential Manager caps a secret at 2560 bytes.

use super::{BackendError, SecretBackend};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The item's account name, before its generation.
pub const ITEM_PREFIX: &str = ":tokens.";

/// The account name of generation `generation`'s item.
pub fn item_name(generation: u64) -> String {
    format!("{ITEM_PREFIX}{generation}")
}

/// The generation an account name is the item of; `None` for any other account.
pub fn generation_of(account: &str) -> Option<u64> {
    let digits = account.strip_prefix(ITEM_PREFIX)?;
    // Only the canonical form: `:tokens.01` is no item of ours.
    if digits.is_empty() || (digits.len() > 1 && digits.starts_with('0')) || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse().ok()
}

#[derive(Serialize, Deserialize)]
struct ItemSecret {
    version: u32,
    tokens: BTreeMap<String, String>,
}

/// The item's secret for `tokens`.
pub fn encode(tokens: &BTreeMap<String, String>) -> String {
    serde_json::to_string(&ItemSecret { version: 1, tokens: tokens.clone() }).expect("a map of strings serializes")
}

/// The tokens in an item's secret; `None` if it isn't one (never says what's in it).
pub fn decode(secret: &str) -> Option<BTreeMap<String, String>> {
    serde_json::from_str::<ItemSecret>(secret).ok().filter(|s| s.version == 1).map(|s| s.tokens)
}

/// A secret store whose items can be listed: the Keychain (`macos::MacKeychain`), tests' fakes.
pub trait ListedBackend: SecretBackend {
    /// The account names of the service's items, read without their secrets (so never a prompt).
    fn accounts(&self) -> Result<Vec<String>, BackendError>;
}

#[derive(Default)]
struct State {
    loaded: bool,
    /// The current item's generation; `None`: there's none.
    current: Option<u64>,
    tokens: BTreeMap<String, String>,
    /// The new build's item while an update's swap is under way (`hand_off`, `finish_hand_off`): not
    /// this build's to read, nor to delete.
    pending: Option<u64>,
}

/// An update's hand-off, sent: the generation the new build saved the tokens as, and how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandedOff {
    pub generation: u64,
    pub tokens: usize,
}

/// The tokens' one item over `backend`, read once and kept in memory: a [`SecretBackend`] by account
/// name, as `SystemTokenStore` uses the keyring.
pub struct OneItem<B: ListedBackend> {
    backend: B,
    state: Mutex<State>,
}

impl<B: ListedBackend> OneItem<B> {
    pub fn new(backend: B) -> Self {
        Self { backend, state: Mutex::new(State::default()) }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("token item poisoned")
    }

    /// The generations of the items there are, lowest first.
    fn generations(&self) -> Result<Vec<u64>, BackendError> {
        let mut g: Vec<u64> = self.backend.accounts()?.iter().filter_map(|a| generation_of(a)).collect();
        g.sort_unstable();
        g.dedup();
        Ok(g)
    }

    /// Generation `generation`'s tokens. One that isn't ours to read (a hand-made item) counts as
    /// empty: the next write replaces it.
    fn read(&self, generation: u64) -> Result<BTreeMap<String, String>, BackendError> {
        match self.backend.get(&item_name(generation))? {
            Some(secret) => Ok(decode(&secret).unwrap_or_else(|| {
                tracing::warn!(
                    "the Keychain item {} isn't GitVolt's tokens: it will be replaced",
                    item_name(generation)
                );
                BTreeMap::new()
            })),
            // Deleted since it was listed.
            None => Ok(BTreeMap::new()),
        }
    }

    /// The item read into memory, once; any older generation left behind (a delete that failed) goes.
    fn load(&self, st: &mut State) -> Result<(), BackendError> {
        if st.loaded {
            return Ok(());
        }
        let gens = self.generations()?;
        let current = gens.last().copied();
        st.tokens = match current {
            Some(g) => self.read(g)?,
            None => BTreeMap::new(),
        };
        st.current = current;
        st.loaded = true;
        for g in gens.iter().filter(|g| Some(**g) != current) {
            let _ = self.backend.delete(&item_name(*g));
        }
        Ok(())
    }

    /// Saves `change` applied to the tokens as the next generation, then deletes the others. Another
    /// process's newer item (a preview build sharing the tokens) is read first, so its change stays.
    fn commit(&self, st: &mut State, change: impl FnOnce(&mut BTreeMap<String, String>)) -> Result<(), BackendError> {
        self.load(st)?;
        let all = self.generations()?;
        // A write during an update's swap: after the new build's item, which stays.
        let gens: Vec<u64> = all.iter().copied().filter(|g| Some(*g) != st.pending).collect();
        let latest = gens.last().copied();
        if latest != st.current {
            st.tokens = match latest {
                Some(g) => self.read(g)?,
                None => BTreeMap::new(),
            };
            st.current = latest;
        }
        let mut tokens = st.tokens.clone();
        change(&mut tokens);
        if tokens == st.tokens {
            return Ok(());
        }
        if tokens.is_empty() {
            for g in &gens {
                let _ = self.backend.delete(&item_name(*g));
            }
            st.current = None;
            st.tokens = tokens;
            return Ok(());
        }
        let olds = gens;
        let next = latest.max(st.pending).map_or(0, |g| g + 1);
        // A new item, never an update of an older one: its creator is this build.
        let _ = self.backend.delete(&item_name(next));
        self.backend.set(&item_name(next), &encode(&tokens))?;
        for g in olds.iter().filter(|g| **g != next) {
            if let Err(e) = self.backend.delete(&item_name(*g)) {
                tracing::warn!("the older Keychain item {} wasn't deleted: {}", item_name(*g), e.reason());
            }
        }
        st.current = Some(next);
        st.tokens = tokens;
        Ok(())
    }

    /// At launch: the item read (the one Keychain prompt after an update that handed nothing over),
    /// and `legacy`'s tokens (the per-account items of the accounts that say Keyring) copied into it,
    /// once, from their own items. A token that can't be read stays where it is, read on its
    /// account's first use as before.
    pub fn preload(&self, legacy: &[String]) -> Result<(), BackendError> {
        let mut st = self.lock();
        self.load(&mut st)?;
        let mut found = BTreeMap::new();
        for account in legacy.iter().filter(|a| !st.tokens.contains_key(*a) && generation_of(a).is_none()) {
            match self.backend.get(account) {
                Ok(Some(token)) => {
                    found.insert(account.clone(), token);
                }
                Ok(None) => {}
                Err(e) => tracing::warn!("the Keychain item {account} wasn't read: {}", e.reason()),
            }
        }
        if found.is_empty() {
            return Ok(());
        }
        let n = found.len();
        self.commit(&mut st, |t| t.extend(found))?;
        tracing::info!("{n} forge token(s) copied into GitVolt's Keychain item");
        Ok(())
    }

    /// An update's hand-off, before the swap, with the item locked throughout (no write in between):
    /// calls `send` with the generation the new build saves its item as and the tokens. `Ok(None)`: no
    /// tokens, or they can't be read now (the caller keeps interaction off, so that's instead of a
    /// prompt); nothing is sent. Once sent, [`finish_hand_off`](Self::finish_hand_off) after the swap.
    pub fn hand_off<E>(
        &self,
        send: impl FnOnce(u64, &BTreeMap<String, String>) -> Result<(), E>,
    ) -> Result<Option<HandedOff>, E> {
        let mut st = self.lock();
        if self.load(&mut st).is_err() {
            return Ok(None);
        }
        let Ok(gens) = self.generations() else { return Ok(None) };
        let latest = gens.last().copied();
        if latest != st.current {
            // Another build's newer item, which this one may not read without a prompt.
            let Some(g) = latest else { return Ok(None) };
            match self.read(g) {
                Ok(t) => {
                    st.tokens = t;
                    st.current = Some(g);
                }
                Err(_) => return Ok(None),
            }
        }
        if st.tokens.is_empty() {
            return Ok(None);
        }
        let next = st.current.map_or(0, |g| g + 1);
        send(next, &st.tokens)?;
        st.pending = Some(next);
        Ok(Some(HandedOff { generation: next, tokens: st.tokens.len() }))
    }

    /// After the swap: installed, the new build's item is the current one, and this build's older
    /// ones go (deleting asks nothing; a later write of this build saves the generation after it, which
    /// the new build reads after a prompt); not installed, the new build's item goes.
    pub fn finish_hand_off(&self, generation: u64, installed: bool) {
        let mut st = self.lock();
        st.pending = None;
        let delete = |g: u64| {
            if let Err(e) = self.backend.delete(&item_name(g)) {
                tracing::warn!("the Keychain item {} wasn't deleted: {}", item_name(g), e.reason());
            }
        };
        if !installed {
            delete(generation);
            return;
        }
        for g in self.generations().unwrap_or_default().into_iter().filter(|g| *g < generation) {
            delete(g);
        }
        if st.current.is_none_or(|c| c < generation) {
            st.current = Some(generation);
        }
    }
}

impl<B: ListedBackend> SecretBackend for OneItem<B> {
    fn set(&self, account: &str, secret: &str) -> Result<(), BackendError> {
        let mut st = self.lock();
        self.commit(&mut st, |t| {
            t.insert(account.to_string(), secret.to_string());
        })
    }

    fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
        let mut st = self.lock();
        self.load(&mut st)?;
        if let Some(t) = st.tokens.get(account) {
            return Ok(Some(t.clone()));
        }
        if generation_of(account).is_some() {
            return Ok(None);
        }
        // Not copied in yet (an account whose read failed at launch, one a downgraded build added):
        // its own item, once.
        let Some(token) = self.backend.get(account)? else { return Ok(None) };
        if let Err(e) = self.commit(&mut st, |t| {
            t.insert(account.to_string(), token.clone());
        }) {
            tracing::warn!("the token of {account} wasn't copied into GitVolt's Keychain item: {}", e.reason());
        }
        Ok(Some(token))
    }

    fn delete(&self, account: &str) -> Result<(), BackendError> {
        let mut st = self.lock();
        let rewritten = self.commit(&mut st, |t| {
            t.remove(account);
        });
        // Its own item from an earlier build, if any, goes too (deleting asks for nothing).
        let own = self.backend.delete(account);
        rewritten?;
        own
    }
}

#[cfg(test)]
mod tests;

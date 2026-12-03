//! Spell check, for the fields that have it (`TextInput::spell_check`), as the CEF build's Chromium checks them: offline,
//! English (US) only, with Chromium's own en_US dictionary (`assets/dictionaries/`, docs/licensing.md), so the same words
//! pass. spellbook reads it: Hunspell's format and rules, in Rust.
//!
//! The dictionary loads the first time a field asks for it, off the UI thread; until then nothing is marked. The words the
//! user adds are a plain list in the config folder (`custom.rs`), which also takes in those added in the CEF build.

mod custom;
pub(crate) mod words;

use gpui::App;
use spellbook::Dictionary;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

const AFF: &str = include_str!("../assets/dictionaries/en_US.aff");
const DIC: &str = include_str!("../assets/dictionaries/en_US.dic");
/// The words Chromium adds to the dictionary (its `en_US.dic_delta`, in the `.bdic` the CEF build ships).
const DIC_DELTA: &str = include_str!("../assets/dictionaries/en_US.dic_delta");
/// Chromium's `kMaxSuggestions`.
const MAX_SUGGESTIONS: usize = 5;

pub(crate) struct Speller {
    dict: Dictionary,
    added: RwLock<custom::Words>,
    /// Counts changes to the user's words: a field's marks from before one are stale.
    version: AtomicU64,
}

impl Speller {
    fn load(added: custom::Words) -> Self {
        // A `.dic` file's first line is only a size hint: the delta's words follow on.
        let dic = format!("{DIC}\n{DIC_DELTA}");
        let dict = Dictionary::new(AFF, &dic).expect("the bundled dictionary parses");
        Self { dict, added: RwLock::new(added), version: AtomicU64::new(0) }
    }

    pub(crate) fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub(crate) fn check(&self, word: &str) -> bool {
        self.dict.check(word) || self.is_added(word)
    }

    /// In the user's own words. As Chromium's custom dictionary, an exact match: "Gitvolt" isn't "gitvolt".
    pub(crate) fn is_added(&self, word: &str) -> bool {
        self.added.read().is_ok_and(|w| w.contains(word))
    }

    pub(crate) fn suggest(&self, word: &str) -> Vec<String> {
        let mut out = Vec::new();
        self.dict.suggest(word, &mut out);
        out.truncate(MAX_SUGGESTIONS);
        out
    }

    pub(crate) fn add(&self, word: &str) {
        if self.added.write().is_ok_and(|mut w| w.add(word)) {
            self.version.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn remove(&self, word: &str) {
        if self.added.write().is_ok_and(|mut w| w.remove(word)) {
            self.version.fetch_add(1, Ordering::Relaxed);
        }
    }
}

static SPELLER: OnceLock<Speller> = OnceLock::new();
static LOADING: AtomicBool = AtomicBool::new(false);

/// The speller once it's loaded.
pub(crate) fn loaded() -> Option<&'static Speller> {
    SPELLER.get()
}

/// A test's speller, loaded now, without the user's words. A test that doesn't call it has no spell check.
#[cfg(test)]
pub(crate) fn load_for_test() -> &'static Speller {
    SPELLER.get_or_init(|| Speller::load(custom::Words::default()))
}

/// The speller, or `None` while it loads: the first call starts the load, in the background, and the windows draw again
/// when it's done.
pub(crate) fn speller(cx: &mut App) -> Option<&'static Speller> {
    if let Some(s) = loaded() {
        return Some(s);
    }
    if !cfg!(test) && !LOADING.swap(true, Ordering::Relaxed) {
        let load = cx.background_executor().spawn(async {
            SPELLER.get_or_init(|| Speller::load(custom::Words::open_user()));
        });
        cx.spawn(async move |cx| {
            load.await;
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
    None
}

#[cfg(test)]
mod tests;

//! The words the user added to the dictionary: one a line in `custom-dictionary.txt`, in the config folder, as Chromium
//! keeps its custom dictionary in the CEF build's profile.
//!
//! The CEF build's words come over too, while both builds are in use: at load, each of its profiles' `Custom Dictionary.txt`
//! that changed since the last time is merged in (never written to). `dictionary-imports.txt` remembers each one's MD5.

use md5::{Digest, Md5};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const FILE: &str = "custom-dictionary.txt";
const IMPORTS: &str = "dictionary-imports.txt";
/// Chromium's file in each profile, and the copy it keeps of the last good one.
const CEF_FILE: &str = "Custom Dictionary.txt";
const CEF_BACKUP: &str = "Custom Dictionary.txt.backup";
/// The CEF build's Tauri identifier: its Chromium profiles are in `<cache folder>/<identifier>/cef/`.
const CEF_IDENTIFIER: &str = "com.gitvolt.desktop";
/// Chromium's `kMaxCustomDictionaryWordBytes`.
const MAX_WORD_BYTES: usize = 99;

#[derive(Debug, Default)]
pub(super) struct Words {
    set: BTreeSet<String>,
    /// Where they're kept; `None` in a test.
    file: Option<PathBuf>,
}

impl Words {
    /// The user's words, with the CEF build's merged in.
    pub(super) fn open_user() -> Self {
        let dir = gitvolt_core::paths::config_base().join(crate::APP_DIR);
        let cef = gitvolt_core::paths::cache_base().map(|c| c.join(CEF_IDENTIFIER).join("cef"));
        Self::open(&dir, cef.as_deref())
    }

    pub(super) fn open(dir: &Path, cef: Option<&Path>) -> Self {
        let file = dir.join(FILE);
        let set = std::fs::read_to_string(&file).map(|t| parse_list(&t).collect()).unwrap_or_default();
        let mut words = Self { set, file: Some(file) };
        if let Some(cef) = cef {
            let mut seen = read_imports(&dir.join(IMPORTS));
            let (added, changed) = import_cef(cef, &mut seen, &mut words.set);
            if added {
                words.save();
            }
            if changed {
                write_imports(&dir.join(IMPORTS), &seen);
            }
        }
        words
    }

    pub(super) fn contains(&self, word: &str) -> bool {
        self.set.contains(word)
    }

    /// Whether it's new.
    pub(super) fn add(&mut self, word: &str) -> bool {
        let added = is_valid(word) && self.set.insert(word.to_string());
        if added {
            self.save();
        }
        added
    }

    pub(super) fn remove(&mut self, word: &str) -> bool {
        let removed = self.set.remove(word);
        if removed {
            self.save();
        }
        removed
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let text: String = self.set.iter().map(|w| format!("{w}\n")).collect();
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // A new file renamed over the old: a crash mid-write leaves the old list, not half of it.
        let tmp = file.with_extension("txt.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, file);
        }
    }
}

/// A word as Chromium keeps one (`IsValidWord`): not empty, at most 99 bytes, no white space at either end.
fn is_valid(word: &str) -> bool {
    !word.is_empty() && word.len() <= MAX_WORD_BYTES && word.trim() == word && !word.contains(['\n', '\r'])
}

/// A word list's words: a line each, trimmed, blank lines and invalid words left out.
pub(super) fn parse_list(text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines().map(str::trim).filter(|w| is_valid(w)).map(str::to_string)
}

/// The words of Chromium's `Custom Dictionary.txt` (`spellcheck_custom_dictionary.cc`'s `LoadFile`): a word a line, then
/// `checksum_v1 = ` and the MD5 of what's before it. `None` when the checksum doesn't match: a file half written.
pub(super) fn parse_chromium(bytes: &[u8]) -> Option<Vec<String>> {
    const PREFIX: &[u8] = b"checksum_v1 = ";
    let mut words = bytes;
    if let Some(at) = bytes.windows(PREFIX.len()).rposition(|w| w == PREFIX) {
        words = &bytes[..at];
        let sum = std::str::from_utf8(&bytes[at + PREFIX.len()..]).ok()?;
        if format!("{:x}", Md5::digest(words)) != sum {
            return None;
        }
    }
    let text = String::from_utf8_lossy(words);
    let mut out: Vec<String> = parse_list(&text).filter(|w| !w.contains('\u{FFFD}')).collect();
    out.sort();
    out.dedup();
    Some(out)
}

/// A profile's words: its file, or the backup Chromium made of the last good one when the file's checksum is wrong.
fn read_profile(dir: &Path) -> Option<Vec<String>> {
    let read = |name| std::fs::read(dir.join(name)).ok().and_then(|b| parse_chromium(&b));
    read(CEF_FILE).or_else(|| read(CEF_BACKUP))
}

/// Merges into `words` the words of every profile under `cef` (Chromium's root folder: `Default/`, `Profile-<id>/`) whose
/// file changed since `seen` (each file's MD5, by path) last saw it. Whether any word was new, and whether `seen` changed.
pub(super) fn import_cef(
    cef: &Path,
    seen: &mut BTreeMap<String, String>,
    words: &mut BTreeSet<String>,
) -> (bool, bool) {
    let (mut added, mut changed) = (false, false);
    let Ok(dirs) = std::fs::read_dir(cef) else { return (false, false) };
    let mut dirs: Vec<PathBuf> = dirs.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for dir in dirs {
        let file = dir.join(CEF_FILE);
        let Ok(bytes) = std::fs::read(&file) else { continue };
        let sum = format!("{:x}", Md5::digest(&bytes));
        let key = file.to_string_lossy().into_owned();
        if seen.get(&key) == Some(&sum) {
            continue;
        }
        for w in read_profile(&dir).unwrap_or_default() {
            added |= words.insert(w);
        }
        seen.insert(key, sum);
        changed = true;
    }
    (added, changed)
}

/// `dictionary-imports.txt`: an MD5, a tab and a path a line.
fn read_imports(path: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).map(|(sum, p)| (p.to_string(), sum.to_string())).collect()
}

fn write_imports(path: &Path, seen: &BTreeMap<String, String>) {
    let text: String = seen.iter().map(|(p, sum)| format!("{sum}\t{p}\n")).collect();
    let _ = std::fs::write(path, text);
}

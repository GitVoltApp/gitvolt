use super::custom::{Words, import_cef, parse_chromium, parse_list};
use super::words::{is_fence, words};
use md5::{Digest, Md5};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn checked(line: &str) -> Vec<&str> {
    words(line).into_iter().map(|r| &line[r]).collect()
}

#[test]
fn words_are_letters_and_inner_apostrophes() {
    assert_eq!(checked("Fix teh bug, doesn't it?"), ["Fix", "teh", "bug", "doesn't", "it"]);
    assert_eq!(checked("the ferry’s 'quoted' word"), ["the", "ferry’s", "quoted", "word"]);
    assert_eq!(checked("well-known"), ["well", "known"]);
    assert_eq!(checked("Teh TEH"), ["Teh", "TEH"]);
}

#[test]
fn identifiers_hashes_and_numbers_are_not_checked() {
    assert_eq!(checked("snake_cse and camelCsae"), ["and"]);
    assert_eq!(checked("revert 3f2a9c1e and deadbeef1, abc123 and 10th"), ["revert", "and", "and"]);
    assert_eq!(checked("see log.txt and e.g. this"), ["see", "and", "this"]);
}

#[test]
fn urls_paths_mentions_and_addresses_are_not_checked() {
    assert_eq!(checked("at https://exmple.com/pathh and www.harbr.example now"), ["at", "and", "now"]);
    assert_eq!(checked("[the docs](https://exmple.com/gide) here"), ["the", "docs", "here"]);
    assert_eq!(checked("thanks @adaa and #fixx"), ["thanks", "and"]);
    assert_eq!(checked("mail ada.quay@harbr.example today"), ["mail", "today"]);
    assert_eq!(checked("edit src/mian.rs or docs\\Usres"), ["edit", "or"]);
}

#[test]
fn code_spans_and_fences_are_not_checked() {
    assert_eq!(checked("call `codde` then ``a ` b`` done"), ["call", "then", "done"]);
    assert_eq!(checked("an `unclosed span"), ["an", "unclosed", "span"]);
    assert!(is_fence("```rust") && is_fence("   ~~~") && !is_fence("    ```") && !is_fence("text ```"));
}

#[test]
fn emoji_and_other_scripts_are_not_words() {
    assert_eq!(checked("ship 🚢 it :tada: now"), ["ship", "it", "now"]);
    assert_eq!(checked("café naïve Ελλάδα"), ["café", "naïve"]);
    // A carriage return a CRLF line keeps is a separator, not part of the word before it.
    let line = "fix teh\r";
    assert_eq!(words(line), [0..3, 4..7]);
}

#[test]
fn the_dictionary_is_chromiums_with_its_additions() {
    let s = super::load_for_test();
    for w in ["harbor", "doesn't", "ferry's", "World", "TEH"] {
        assert_eq!(s.check(w), w != "TEH", "{w}");
    }
    // From Chromium's `en_US.dic_delta`.
    assert!(s.check("API") && s.check("ATPase"));
    assert!(!s.check("wrold") && !s.check("Shoudl"));
    let sugg = s.suggest("Wrold");
    assert!(sugg.len() <= 5 && sugg.iter().any(|w| w == "World"), "{sugg:?}");
    assert!(s.suggest("xyzzyq").len() <= 5);
}

#[test]
fn an_added_word_passes_exactly_and_bumps_the_version() {
    let s = super::Speller::load(Words::default());
    assert!(!s.check("Gitvolt"));
    s.add("Gitvolt");
    assert_eq!((s.check("Gitvolt"), s.check("gitvolt"), s.version()), (true, false, 1));
    s.add("Gitvolt");
    assert_eq!(s.version(), 1, "nothing new");
    s.remove("Gitvolt");
    assert_eq!((s.check("Gitvolt"), s.version()), (false, 2));
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gitvolt-spell-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A `Custom Dictionary.txt` as Chromium writes one.
fn chromium_file(words: &[&str]) -> Vec<u8> {
    let body: String = words.iter().map(|w| format!("{w}\n")).collect();
    format!("{body}checksum_v1 = {:x}", Md5::digest(body.as_bytes())).into_bytes()
}

#[test]
fn chromiums_file_parses_without_its_checksum_line() {
    assert_eq!(parse_chromium(&chromium_file(&["Wrold", "harbr"])).unwrap(), ["Wrold", "harbr"]);
    // CRLF, blank lines, white space and duplicates; no checksum at all is a valid file too.
    assert_eq!(parse_chromium(b"quay\r\n\r\n  tidewater \r\nquay\r\n\n").unwrap(), ["quay", "tidewater"]);
    let mut bad = chromium_file(&["Wrold"]);
    bad[0] = b'X';
    assert_eq!(parse_chromium(&bad), None, "a checksum that doesn't match: not trusted");
    assert_eq!(parse_chromium(&chromium_file(&[])).unwrap(), Vec::<String>::new());
    let long = "a".repeat(100);
    assert_eq!(parse_chromium(long.as_bytes()).unwrap(), Vec::<String>::new(), "longer than Chromium keeps");
}

#[test]
fn our_list_is_a_word_a_line() {
    assert_eq!(parse_list("one\r\n\n two \nthree").collect::<Vec<_>>(), ["one", "two", "three"]);
}

#[test]
fn added_words_persist_in_the_config_folder() {
    let dir = temp("persist");
    let mut w = Words::open(&dir, None);
    assert!(w.add("harbr") && w.add("quayside") && !w.add("harbr") && !w.add(" spaced"));
    assert!(w.remove("quayside") && !w.remove("quayside"));
    assert_eq!(std::fs::read_to_string(dir.join("custom-dictionary.txt")).unwrap(), "harbr\n");
    let again = Words::open(&dir, None);
    assert!(again.contains("harbr") && !again.contains("quayside"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_cef_builds_words_come_over_when_its_file_changes() {
    let dir = temp("import");
    let cef = dir.join("cef");
    let (a, b) = (cef.join("Default"), cef.join("Profile-x1"));
    for p in [&a, &b, &cef.join("Dictionaries")] {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(a.join("Custom Dictionary.txt"), chromium_file(&["Wrold", "harbr"])).unwrap();
    std::fs::write(b.join("Custom Dictionary.txt"), chromium_file(&["harbr", "quayside"])).unwrap();
    let mut seen = BTreeMap::new();
    let mut words: BTreeSet<String> = ["ours".to_string()].into();
    assert_eq!(import_cef(&cef, &mut seen, &mut words), (true, true));
    assert_eq!(words.iter().collect::<Vec<_>>(), ["Wrold", "harbr", "ours", "quayside"]);
    // Unchanged: not read again, so a word removed here stays removed.
    words.remove("Wrold");
    assert_eq!(import_cef(&cef, &mut seen, &mut words), (false, false));
    assert!(!words.contains("Wrold"));
    // A word added in the CEF build later comes over.
    std::fs::write(a.join("Custom Dictionary.txt"), chromium_file(&["Wrold", "harbr", "tidewater"])).unwrap();
    assert_eq!(import_cef(&cef, &mut seen, &mut words), (true, true));
    assert!(words.contains("tidewater") && words.contains("Wrold"));
    // A file with a bad checksum: the backup Chromium kept.
    let mut bad = chromium_file(&["broken"]);
    bad[0] = b'X';
    std::fs::write(b.join("Custom Dictionary.txt"), bad).unwrap();
    std::fs::write(b.join("Custom Dictionary.txt.backup"), chromium_file(&["backedup"])).unwrap();
    assert_eq!(import_cef(&cef, &mut seen, &mut words), (true, true));
    assert!(words.contains("backedup") && !words.contains("broken"));
    // Through `Words::open`: merged, saved, and remembered, never written to the CEF profile.
    let config = dir.join("config");
    let w = Words::open(&config, Some(&cef));
    assert!(w.contains("backedup") && w.contains("tidewater"));
    assert!(std::fs::read_to_string(config.join("custom-dictionary.txt")).unwrap().contains("tidewater\n"));
    assert_eq!(std::fs::read_to_string(config.join("dictionary-imports.txt")).unwrap().lines().count(), 2);
    let before = std::fs::read(a.join("Custom Dictionary.txt")).unwrap();
    Words::open(&config, Some(&cef));
    assert_eq!(std::fs::read(a.join("Custom Dictionary.txt")).unwrap(), before);
    // No CEF folder, or no file in it: nothing.
    assert_eq!(import_cef(&dir.join("missing"), &mut BTreeMap::new(), &mut BTreeSet::new()), (false, false));
    std::fs::remove_dir_all(&dir).unwrap();
}

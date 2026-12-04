//! 1.x's Local Storage, copied once: the web UI kept its unsent drafts and some view preferences in the Chromium
//! profile's Local Storage (`<cache>/com.gitvolt.desktop/cef/<profile>/Local Storage/leveldb`), a LevelDB. On the first
//! start that finds one, what 2.0 has a place for is copied into `drafts.json` and `layout.json`, never over what's
//! there, and a marker says it's done. The profile is only read: its files are read into memory and opened there
//! (`rusty-leveldb`'s `MemEnv`), so nothing of LevelDB's writes reaches the disk.
//!
//! Copied: the commit message drafts (and 1.x's older per-key ones), a merge's message set aside, the MR/PR drafts, the
//! zoom, the density, the diff's mode, whitespace, wrap, Markdown and table views, the file list's Path or Tree and
//! sort, Advance after staging, the MR/PR panel's dock, the details and WIP splits, File History's list width, the last
//! "Open in…" app and the Open screen's and branch picker's orders. Not copied: mirrors of `settings.json` (the theme,
//! the UI font), and what 2.0 doesn't keep between runs (the image background).

use rusty_leveldb::env::Env;
use rusty_leveldb::{LdbIterator, MemEnv};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// 1.x's app identifier, its cache folder's name (as `spell/custom.rs`'s).
const CEF_IDENTIFIER: &str = "com.gitvolt.desktop";
const MARKER: &str = "local-storage-imported";
/// What's read of one profile's database: Local Storage holds a few kilobytes of GitVolt's.
const MAX_BYTES: u64 = 64 << 20;

/// At startup, before the layout and drafts are read. Does nothing once done, or where 1.x never ran.
pub(crate) fn import_once() {
    if cfg!(test) {
        return;
    }
    let Some(cef) = gitvolt_core::paths::cache_base().map(|c| c.join(CEF_IDENTIFIER).join("cef")) else { return };
    let config = gitvolt_core::paths::config_base().join(crate::APP_DIR);
    if config.join(MARKER).exists() || !cef.is_dir() {
        return;
    }
    let stored = profiles(&cef).iter().map(|db| read_db(db)).fold(BTreeMap::new(), |mut all, one| {
        for (k, v) in one {
            all.entry(k).or_insert(v);
        }
        all
    });
    let (Some(layout), Some(drafts)) = (crate::layout::file(), crate::wip::drafts::drafts_file()) else { return };
    let read = |p: &Path| std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let (mut l, mut d) = (read(&layout).unwrap_or_else(|| json!({})), read(&drafts).unwrap_or_else(|| json!({})));
    let (l0, d0) = (l.clone(), d.clone());
    import(&stored, &mut l, &mut d);
    let write = |p: &Path, v: &Value| {
        p.parent().map(std::fs::create_dir_all);
        std::fs::write(p, v.to_string())
    };
    if (l != l0 && write(&layout, &l).is_err()) || (d != d0 && write(&drafts, &d).is_err()) {
        return;
    }
    std::fs::create_dir_all(&config).ok();
    std::fs::write(config.join(MARKER), format!("{}\n", cef.display())).ok();
}

/// Each profile's Local Storage database (`Default`, `Profile-<id>`), the last written first: a key in more than one
/// is taken from the profile 1.x used last.
fn profiles(cef: &Path) -> Vec<PathBuf> {
    let written = |db: &Path| {
        std::fs::read_dir(db).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()?.modified().ok()).max()
    };
    let mut found: Vec<(Option<std::time::SystemTime>, PathBuf)> = std::fs::read_dir(cef)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("Local Storage").join("leveldb"))
        .filter(|p| p.is_dir())
        .map(|p| (written(&p), p))
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found.into_iter().map(|(_, p)| p).collect()
}

/// A database's files, read: not its lock or its logs.
fn read_db(dir: &Path) -> BTreeMap<String, String> {
    let mut files = Vec::new();
    let mut total = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let wanted = name == "CURRENT"
            || name.starts_with("MANIFEST-")
            || [".log", ".ldb", ".sst"].iter().any(|x| name.ends_with(x));
        let Some(len) = e.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()) else { continue };
        total += len;
        if !wanted || total > MAX_BYTES {
            continue;
        }
        if let Ok(bytes) = std::fs::read(e.path()) {
            files.push((name, bytes));
        }
    }
    entries(files)
}

/// The GitVolt keys in a database made of `files`, opened in memory: each origin's `gitvolt.*` keys, decoded.
fn entries(files: Vec<(String, Vec<u8>)>) -> BTreeMap<String, String> {
    let dir = Path::new("/localstorage");
    let env = MemEnv::new();
    env.mkdir(dir).ok();
    for (name, bytes) in files {
        let Ok(mut w) = env.open_writable_file(&dir.join(name)) else { return BTreeMap::new() };
        if w.write_all(&bytes).is_err() {
            return BTreeMap::new();
        }
    }
    let mut options = rusty_leveldb::in_memory();
    options.env = Rc::new(Box::new(env));
    options.create_if_missing = false;
    let Ok(mut db) = rusty_leveldb::DB::open(dir, options) else { return BTreeMap::new() };
    let Ok(mut it) = db.new_iter() else { return BTreeMap::new() };
    let mut out = BTreeMap::new();
    while let Some((k, v)) = it.next() {
        if let (Some(key), Some(value)) = (script_key(&k), decode(&v))
            && key.starts_with("gitvolt.")
        {
            out.entry(key).or_insert(value);
        }
    }
    out
}

/// Chromium's key for a page's item: `_`, the origin, a NUL, then the item's name as `decode` reads it.
fn script_key(k: &[u8]) -> Option<String> {
    let rest = k.strip_prefix(b"_")?;
    let at = rest.iter().position(|b| *b == 0)?;
    decode(&rest[at + 1..])
}

/// Chromium's string: a format byte, then UTF-16LE (0) or Latin-1 (1).
fn decode(v: &[u8]) -> Option<String> {
    match v.split_first()? {
        (0, s) if s.len() % 2 == 0 => {
            String::from_utf16(&s.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>()).ok()
        }
        (1, s) => Some(s.iter().map(|b| char::from(*b)).collect()),
        _ => None,
    }
}

/// `layout` and `drafts` (the files' JSON) with what `stored` has that they don't.
fn import(stored: &BTreeMap<String, String>, layout: &mut Value, drafts: &mut Value) {
    let json = |k: &str| stored.get(k).and_then(|s| serde_json::from_str::<Value>(s).ok());
    let text = |k: &str| stored.get(k).map(String::as_str);
    let set = |at: &mut Value, k: &str, v: Value| {
        if !at.is_object() {
            *at = json!({});
        }
        if at.get(k).is_none() && !v.is_null() {
            at[k] = v;
        }
    };
    // `[k] = v` panics on a value that isn't an object (or null): a hand-edited file must not stop the app starting.
    if !layout.is_object() {
        *layout = json!({});
    }
    let prefs = &mut layout["prefs"];
    if let Some(z) = text("gitvolt.zoom.v1").and_then(|s| s.trim().parse::<u64>().ok()) {
        set(prefs, "zoom", json!(z));
    }
    if let Some(d) = text("gitvolt.density.v1").filter(|d| ["compact", "standard", "comfortable"].contains(d)) {
        set(prefs, "density", json!(d));
    }
    if let Some(f) = json("gitvolt.fileList.v1") {
        set(prefs, "advanceAfterStage", f["advanceAfterStage"].as_bool().map_or(Value::Null, Value::from));
        set(
            prefs,
            "fileListMode",
            f["mode"].as_str().filter(|m| ["path", "tree"].contains(m)).map_or(Value::Null, Value::from),
        );
        set(
            prefs,
            "fileListSort",
            f["sort"].as_str().filter(|m| ["path", "status"].contains(m)).map_or(Value::Null, Value::from),
        );
    }
    if let Some(p) = json("gitvolt.diffPrefs.v1") {
        let one_of = |v: &Value, of: &[&str]| v.as_str().filter(|s| of.contains(s)).map_or(Value::Null, Value::from);
        set(prefs, "diffMode", one_of(&p["mode"], &["hunk", "inline", "split"]));
        set(prefs, "ignoreWhitespace", p["ignoreWhitespace"].as_bool().map_or(Value::Null, Value::from));
        set(prefs, "wordWrap", p["wordWrap"].as_bool().map_or(Value::Null, Value::from));
        set(prefs, "markdownView", one_of(&p["markdownView"], &["source", "rendered"]));
        set(prefs, "tableView", one_of(&p["tableView"], &["source", "rendered"]));
    }
    if let Some(w) = text("gitvolt.historyListWidth.v1").and_then(|s| s.trim().parse::<f64>().ok()) {
        set(prefs, "historyListWidth", json!(w));
    }
    if let Some(o) = json("gitvolt.openIn.v1").and_then(|o| o["last"].as_str().map(str::to_string)) {
        set(prefs, "openIn", json!(o));
    }
    if let Some(f) = json("gitvolt.flyoutDock.v1").filter(|f| f["docked"].is_boolean()) {
        set(prefs, "flyoutDock", json!({ "docked": f["docked"], "width": f["width"].as_f64() }));
    }
    // 1.x's `savedAt` is in milliseconds; 2.0's in seconds.
    if let Some(Value::Object(mrs)) = json("gitvolt.mrDrafts.v1") {
        if !prefs.is_object() {
            *prefs = json!({});
        }
        if !prefs["mrDrafts"].is_object() {
            prefs["mrDrafts"] = json!({});
        }
        for (k, mut d) in mrs {
            if let Some(ms) = d["savedAt"].as_f64() {
                d["savedAt"] = json!(ms / 1000.);
            }
            set(&mut prefs["mrDrafts"], &k, d);
        }
    }
    if let Some(r) = text("gitvolt.detailsSplit.v1").and_then(|s| s.trim().parse::<f64>().ok()) {
        set(layout, "detailsSplit", json!(r));
    }
    if let Some(w) = json("gitvolt.wipPanel.v1") {
        set(layout, "wipRatio", w["ratio"].as_f64().map_or(Value::Null, Value::from));
        let c = &w["collapsed"];
        if c.is_object() {
            // 2.0's order: conflicted, unstaged, staged.
            let on = |k: &str| c[k].as_bool() == Some(true);
            set(layout, "wipCollapsed", json!([on("conflicted"), on("unstaged"), on("staged")]));
        }
    }
    for (k, of) in [
        ("yourReposOrder", ["recent", "alpha"]),
        ("yourReposLayout", ["merged", "grouped"]),
        ("branchPickerOrder", ["alpha", "recent"]),
    ] {
        if let Some(v) = text(&format!("gitvolt.{k}.v1")).filter(|v| of.contains(v)) {
            set(layout, k, json!(v));
        }
    }
    // Drafts: 1.x's key is the repository's path, a NUL and the worktree's; 2.0's is the worktree's.
    let worktree = |k: &str| k.split_once('\0').map(|(_, wt)| wt.to_string()).filter(|wt| !wt.is_empty());
    let mut wip: BTreeMap<String, (String, String)> = BTreeMap::new();
    if let Some(Value::Object(all)) = json("gitvolt.wipDraft.v2") {
        for (k, d) in all {
            if let (Some(wt), Some(s), Some(b)) = (worktree(&k), d["summary"].as_str(), d["description"].as_str()) {
                wip.insert(wt, (s.to_string(), b.to_string()));
            }
        }
    }
    for (k, v) in stored {
        let (prefix, body) = if let Some(id) = k.strip_prefix("gitvolt.wipDraft.v1:") {
            (id, false)
        } else if let Some(id) = k.strip_prefix("gitvolt.wipBody.v1:") {
            (id, true)
        } else {
            continue;
        };
        let Some(wt) = worktree(prefix) else { continue };
        let d = wip.entry(wt).or_default();
        let field = if body { &mut d.1 } else { &mut d.0 };
        if field.is_empty() {
            *field = v.replace("\r\n", "\n").replace('\r', "\n");
        }
    }
    if !drafts.is_object() {
        *drafts = json!({});
    }
    for (wt, (summary, description)) in wip {
        if !summary.is_empty() || !description.is_empty() {
            set(drafts, &wt, json!({ "summary": summary, "description": description }));
        }
    }
    if let Some(Value::Object(asides)) = json("gitvolt.mergeDraftAside.v1") {
        let mut map = Map::new();
        for (k, a) in asides {
            if let Some(wt) = worktree(&k).filter(|_| a["head"].is_string()) {
                map.insert(wt, a);
            }
        }
        let at = &mut drafts[crate::wip::drafts::ASIDES_KEY];
        for (wt, a) in map {
            set(at, &wt, a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::prelude::v1::test;

    fn latin1(s: &str) -> Vec<u8> {
        let mut v = vec![1];
        v.extend(s.bytes());
        v
    }

    fn utf16(s: &str) -> Vec<u8> {
        let mut v = vec![0];
        v.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        v
    }

    fn item(origin: &str, key: &str) -> Vec<u8> {
        let mut k = format!("_{origin}\0").into_bytes();
        k.extend(latin1(key));
        k
    }

    /// A database as Chromium leaves it, written by LevelDB in memory: some of it in a table, the rest in the log.
    fn chromium_files(items: &[(&str, &str, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
        let dir = Path::new("/made");
        let env: Rc<Box<dyn Env>> = Rc::new(Box::new(MemEnv::new()));
        let mut options = rusty_leveldb::in_memory();
        options.env = env.clone();
        let mut db = rusty_leveldb::DB::open(dir, options).unwrap();
        db.put(b"VERSION", b"1").unwrap();
        for (i, (origin, key, value)) in items.iter().enumerate() {
            db.put(&item(origin, key), value).unwrap();
            if i == 0 {
                db.flush().unwrap();
            }
        }
        db.close().unwrap();
        env.children(dir)
            .unwrap()
            .into_iter()
            .map(|name| {
                let name = name.file_name().unwrap().to_string_lossy().to_string();
                let mut bytes = Vec::new();
                env.open_sequential_file(&dir.join(&name)).unwrap().read_to_end(&mut bytes).unwrap();
                (name, bytes)
            })
            .filter(|(name, _)| name != "LOCK" && !name.starts_with("LOG"))
            .collect()
    }

    #[test]
    fn chromiums_items_are_read_as_its_pages_wrote_them() {
        let files = chromium_files(&[
            ("tauri://localhost", "gitvolt.zoom.v1", latin1("125")),
            ("tauri://localhost", "gitvolt.wipDraft.v2", utf16("{\"x\":\"Grüße ✓\"}")),
            ("https://lighthouse.example.test", "unrelated", latin1("1")),
        ]);
        let got = entries(files);
        assert_eq!(got.get("gitvolt.zoom.v1").map(String::as_str), Some("125"), "from the table");
        assert_eq!(got.get("gitvolt.wipDraft.v2").map(String::as_str), Some("{\"x\":\"Grüße ✓\"}"), "from the log");
        assert_eq!(got.len(), 2, "only GitVolt's");
        assert!(entries(vec![("CURRENT".into(), b"MANIFEST-000009\n".to_vec())]).is_empty(), "a broken one is none");
    }

    #[test]
    fn what_2_0_has_a_place_for_is_copied_and_nothing_it_has_is_replaced() {
        let stored: BTreeMap<String, String> = [
            ("gitvolt.zoom.v1", "125"),
            ("gitvolt.density.v1", "compact"),
            ("gitvolt.diffPrefs.v1", r#"{"mode":"split","ignoreWhitespace":true,"wordWrap":false,"markdownView":"source","htmlView":"source","tableView":"rendered","historyView":"changes"}"#),
            ("gitvolt.fileList.v1", r#"{"mode":"path","sort":"status","advanceAfterStage":false}"#),
            ("gitvolt.wipPanel.v1", r#"{"ratio":0.4,"collapsed":{"unstaged":false,"staged":true,"conflicted":false}}"#),
            ("gitvolt.yourReposOrder.v1", "alpha"),
            ("gitvolt.historyListWidth.v1", "420"),
            ("gitvolt.openIn.v1", r#"{"last":"zed"}"#),
            ("gitvolt.branchPickerOrder.v1", "sideways"),
            ("gitvolt.wipDraft.v2", "{\"/repos/quay\\u0000/repos/quay\":{\"summary\":\"Fix the gate\",\"description\":\"\"},\"/repos/quay\\u0000/repos/quay-wt\":{\"summary\":\"Kept\",\"description\":\"\"}}"),
            ("gitvolt.wipBody.v1:/repos/quay\0/repos/quay", "Why the gate\r\nstuck."),
            ("gitvolt.mrDrafts.v1", "{\"/repos/quay\\u0000topic\":{\"title\":\"Gate\",\"savedAt\":1764770000000}}"),
            ("gitvolt.mergeDraftAside.v1", "{\"/repos/quay\\u0000/repos/quay\":{\"head\":\"abc\",\"draft\":{\"summary\":\"s\",\"description\":\"\"},\"applied\":{\"summary\":\"m\",\"description\":\"\"}}}"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let mut layout = json!({ "prefs": { "zoom": 150 } });
        let mut drafts = json!({ "/repos/quay-wt": { "summary": "2.0's", "description": "" } });
        import(&stored, &mut layout, &mut drafts);
        let p = &layout["prefs"];
        assert_eq!(p["zoom"], 150, "2.0's own stays");
        assert_eq!(
            (p["density"].as_str(), p["diffMode"].as_str(), p["ignoreWhitespace"].as_bool()),
            (Some("compact"), Some("split"), Some(true))
        );
        assert_eq!(
            (p["markdownView"].as_str(), p["tableView"].as_str(), p["advanceAfterStage"].as_bool()),
            (Some("source"), Some("rendered"), Some(false))
        );
        assert_eq!((p["fileListMode"].as_str(), p["fileListSort"].as_str()), (Some("path"), Some("status")));
        assert!(p.get("htmlView").is_none() && p.get("historyView").is_none());
        assert_eq!((p["historyListWidth"].as_f64(), p["openIn"].as_str()), (Some(420.), Some("zed")));
        assert_eq!(p["mrDrafts"]["/repos/quay\0topic"]["savedAt"], 1_764_770_000., "seconds");
        assert_eq!((layout["wipRatio"].as_f64(), &layout["wipCollapsed"]), (Some(0.4), &json!([false, false, true])));
        assert_eq!(layout["yourReposOrder"], "alpha");
        assert!(layout.get("branchPickerOrder").is_none(), "not one of its values");
        assert_eq!(drafts["/repos/quay"], json!({ "summary": "Fix the gate", "description": "Why the gate\nstuck." }));
        assert_eq!(drafts["/repos/quay-wt"]["summary"], "2.0's");
        assert_eq!(drafts[crate::wip::drafts::ASIDES_KEY]["/repos/quay"]["applied"]["summary"], "m");
    }

    #[test]
    fn a_layout_that_is_not_an_object_is_started_afresh() {
        let stored: BTreeMap<String, String> =
            [("gitvolt.mrDrafts.v1".to_string(), "{\"/repos/quay\\u0000topic\":{\"title\":\"Gate\"}}".to_string())]
                .into();
        for (mut layout, mut drafts) in [(json!([1]), json!(2)), (json!({ "prefs": 3 }), json!(null))] {
            import(&stored, &mut layout, &mut drafts);
            assert_eq!(layout["prefs"]["mrDrafts"]["/repos/quay\0topic"]["title"], "Gate");
        }
    }
}

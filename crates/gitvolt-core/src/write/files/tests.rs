use super::*;
use crate::api::Api;
use crate::payload::Eol;
use crate::testing::TestRepo;
use crate::write::test_support::{api, call, journal_step, open, repo, wt};
use serde_json::{Value, json};

async fn save(
    api: &Api,
    id: u32,
    r: &TestRepo,
    path: &str,
    text: &str,
    base: &str,
) -> Result<Value, crate::error::GbError> {
    call(
        api,
        "writeWorktreeFile",
        json!({ "repo": id, "worktree": wt(r.path()), "path": path, "text": text, "base": base }),
    )
    .await
}

fn base(r: &TestRepo, path: &str) -> String {
    crate::blob::worktree_id(r.hash(), &std::fs::read(r.path().join(path)).unwrap())
}

#[test]
fn encode_keeps_the_loaded_encoding_bom_and_line_endings() {
    assert_eq!(encode("a\nb\n", "UTF-8", Eol::Crlf, false).unwrap(), b"a\r\nb\r\n");
    assert_eq!(encode("a\r\nb\n", "UTF-8", Eol::Lf, false).unwrap(), b"a\nb\n");
    assert_eq!(encode("é\n", "UTF-8 BOM", Eol::Lf, true).unwrap(), b"\xEF\xBB\xBF\xC3\xA9\n");
    assert_eq!(encode("é", "UTF-16LE", Eol::None, true).unwrap(), [0xFF, 0xFE, 0xE9, 0x00]);
    assert_eq!(encode("é", "UTF-16BE", Eol::None, false).unwrap(), [0x00, 0xE9], "no BOM unless the file had one");
    assert_eq!(encode("é\n", "ISO-8859-1", Eol::Lf, false).unwrap(), b"\xE9\n");
    let err = encode("€ and ✓", "ISO-8859-1", Eol::Lf, false).unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::InvalidInput);
    assert_eq!(err.message, "This text can't be saved as ISO-8859-1");
}

#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn a_save_writes_atomically_keeps_the_mode_and_returns_the_new_hash() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("run.sh", "#!/bin/sh\r\necho hi\r\n");
    crate::platform::fs::set_mode(r.path().join("run.sh"), 0o755).unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = save(&api, id, &r, "run.sh", "#!/bin/sh\necho bye\n", &base(&r, "run.sh")).await.unwrap();
    assert_eq!(std::fs::read(r.path().join("run.sh")).unwrap(), b"#!/bin/sh\r\necho bye\r\n", "CRLF kept");
    assert_eq!(crate::platform::fs::mode(&std::fs::metadata(r.path().join("run.sh")).unwrap()) & 0o777, 0o755);
    assert_eq!(res["outcome"]["hash"], base(&r, "run.sh"));
    let unstaged: Vec<&str> =
        res["wip"]["unstaged"]["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(unstaged, ["run.sh"], "the response's lists refresh the panel");
    assert_eq!(res["journal"]["undo"]["label"], "save run.sh", "a save is journaled (G.2)");
    let leftovers: Vec<_> = std::fs::read_dir(r.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".gitvolt-save"))
        .collect();
    assert!(leftovers.is_empty());
}

/// An autocrlf file's diff shows its clean (LF) text; saving that text, edited, keeps the
/// file's CRLF, so git sees only the edit.
#[tokio::test]
async fn saving_an_autocrlf_files_clean_text_keeps_its_crlf() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    crate::testing::fixtures::wip_crlf(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let index = r.git(&["rev-parse", ":auto.txt"]);
    let c = call(&api, "diffContents", json!({ "repo": id, "path": "auto.txt", "old": { "kind": "object", "oid": index }, "new": { "kind": "worktree", "worktree": wt(r.path()) }, "force": false })).await.unwrap();
    let text = c["new"]["text"].as_str().unwrap().replace("line 07\n", "line 07 saved\n");
    assert!(!text.contains('\r'));
    save(&api, id, &r, "auto.txt", &text, c["new"]["hash"].as_str().unwrap()).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("auto.txt")).unwrap(), text.replace('\n', "\r\n"));
    assert_eq!(r.git(&["diff", "--numstat", "--", "auto.txt"]), "2\t2\tauto.txt");
}

#[tokio::test]
async fn a_stale_base_is_refused_and_the_file_is_untouched() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let shown = base(&r, "a.txt");
    r.write("a.txt", "changed on disk\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = save(&api, id, &r, "a.txt", "mine\n", &shown).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
    assert_eq!(err.message, "a.txt changed on disk");
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "changed on disk\n");
    let state = call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert!(state["undo"]["entry"].is_null(), "a refused save leaves no journal entry: {state}");
}

/// Undo puts the file back as it was before the save, Redo as saved; the index (a
/// staged half) is left as it was. An untracked file round-trips too.
#[tokio::test]
async fn undo_restores_the_file_and_redo_saves_it_again() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "staged\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "staged\nunstaged\n");
    r.write("new.txt", "untracked\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let staged = r.git(&["diff", "--cached"]);
    for (path, before) in [("a.txt", "staged\nunstaged\n"), ("new.txt", "untracked\n")] {
        let res = save(&api, id, &r, path, "edited\n", &base(&r, path)).await.unwrap();
        assert_eq!(res["journal"]["undo"]["label"], format!("save {path}"));
        assert_eq!(std::fs::read_to_string(r.path().join(path)).unwrap(), "edited\n");
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(std::fs::read_to_string(r.path().join(path)).unwrap(), before, "undo: {path} as it was");
        journal_step(&api, id, r.path(), "redo").await.unwrap();
        assert_eq!(std::fs::read_to_string(r.path().join(path)).unwrap(), "edited\n", "redo: {path} as saved");
    }
    assert_eq!(r.git(&["diff", "--cached"]), staged, "the index is untouched");
    assert_eq!(r.git(&["ls-files", "new.txt"]), "", "still untracked");
}

fn undo_depth(state: &Value) -> Option<u64> {
    state["undo"]["entry"].as_u64()
}

/// Saves of one file in a row coalesce into the first's entry (its
/// `before`, the last one's `after`). One Undo goes back to before the editing session; Redo
/// to the last save. Anything changed in between (here, the file staged) starts a new entry.
#[tokio::test]
async fn saves_of_one_file_in_a_row_are_one_undo_step() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-q", "-m", "b"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let first = save(&api, id, &r, "a.txt", "one\n", &base(&r, "a.txt")).await.unwrap();
    let entry = undo_depth(&first["journal"]).unwrap();
    let second = save(&api, id, &r, "a.txt", "two\n", &base(&r, "a.txt")).await.unwrap();
    assert_eq!(undo_depth(&second["journal"]), Some(entry), "merged into the first save's entry");
    save(&api, id, &r, "a.txt", "three\n", &base(&r, "a.txt")).await.unwrap();
    // Another file's save is its own entry.
    let other = save(&api, id, &r, "b.txt", "b2\n", &base(&r, "b.txt")).await.unwrap();
    assert_ne!(undo_depth(&other["journal"]), Some(entry));
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("b.txt")).unwrap(), "b\n");
    let state = journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a\n", "one Undo: before the first save");
    assert!(undo_depth(&state["journal"]).is_none(), "nothing older: {state}");
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "three\n", "Redo: the last save");
    // Changed in between (staged): a new entry, so Undo stops at the staged state.
    r.git(&["add", "a.txt"]);
    let staged = save(&api, id, &r, "a.txt", "four\n", &base(&r, "a.txt")).await.unwrap();
    assert_ne!(undo_depth(&staged["journal"]), Some(entry));
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "three\n");
}

/// A suggestion applied is a save under its own label, never merged with a
/// save before or after it: Undo takes back the suggestion alone, then the save.
#[tokio::test]
async fn an_applied_suggestion_is_its_own_undo_step() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let apply = |text: &'static str, base: String| {
        call(
            &api,
            "applySuggestion",
            json!({ "repo": id, "worktree": wt(r.path()), "path": "a.txt", "text": text, "base": base, "expect": { "head": null, "refs": {} } }),
        )
    };
    let saved = save(&api, id, &r, "a.txt", "one\n", &base(&r, "a.txt")).await.unwrap();
    let applied = apply("two\n", base(&r, "a.txt")).await.unwrap();
    assert_eq!(applied["journal"]["undo"]["label"], "apply the suggestion to a.txt");
    assert_ne!(undo_depth(&applied["journal"]), undo_depth(&saved["journal"]), "not merged into the save");
    assert_eq!(applied["outcome"]["hash"], crate::blob::worktree_id(r.hash(), b"two\n"));
    let again = apply("three\n", base(&r, "a.txt")).await.unwrap();
    assert_ne!(undo_depth(&again["journal"]), undo_depth(&applied["journal"]), "nor into the last suggestion");
    let after = save(&api, id, &r, "a.txt", "four\n", &base(&r, "a.txt")).await.unwrap();
    assert_ne!(undo_depth(&after["journal"]), undo_depth(&again["journal"]), "a save after it is its own step");
    for want in ["three\n", "two\n", "one\n", "a\n"] {
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), want);
    }
    // Stale, as a save's: nothing written.
    let err = apply("x\n", "0".into()).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a\n");
}

/// HEAD moved since the UI saw it at the MR's head: refused, nothing written.
#[tokio::test]
async fn an_applied_suggestion_is_refused_once_head_moved() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let params = |head: String| json!({ "repo": id, "worktree": wt(r.path()), "path": "a.txt", "text": "x\n", "base": base(&r, "a.txt"), "expect": { "head": head, "refs": {} } });
    let err = call(&api, "applySuggestion", params(r.made_up_oid('1'))).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::RefMoved, "{}", err.message);
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a\n");
    call(&api, "applySuggestion", params(r.git(&["rev-parse", "HEAD"]))).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "x\n");
}

#[tokio::test]
async fn a_conflicted_file_or_one_in_a_nested_repository_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    std::fs::create_dir(r.path().join("inner")).unwrap();
    r.git(&["-C", "inner", "init", "-q"]);
    std::fs::write(r.path().join("inner/x.txt"), "inner\n").unwrap();
    // A conflict on a.txt: two branches change it.
    r.git(&["checkout", "-q", "-b", "other"]);
    r.write("a.txt", "theirs\n");
    r.git(&["commit", "-q", "-am", "theirs"]);
    r.git(&["checkout", "-q", "-"]);
    r.write("a.txt", "ours\n");
    r.git(&["commit", "-q", "-am", "ours"]);
    assert!(r.try_git(&["merge", "other"]).is_err(), "conflicts");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = save(&api, id, &r, "a.txt", "x\n", &base(&r, "a.txt")).await.unwrap_err();
    assert!(err.message.contains("merge conflicts"), "{}", err.message);
    let err = save(&api, id, &r, "inner/x.txt", "x\n", &base(&r, "inner/x.txt")).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::InvalidInput);
    assert_eq!(std::fs::read_to_string(r.path().join("inner/x.txt")).unwrap(), "inner\n");
}

#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn a_symlink_or_a_binary_file_is_never_written() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    std::os::unix::fs::symlink("a.txt", r.path().join("link.txt")).unwrap();
    r.write_bytes("b.bin", b"\0\x01binary");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let link_base = crate::blob::worktree_id(r.hash(), b"a.txt");
    assert_eq!(
        save(&api, id, &r, "link.txt", "x", &link_base).await.unwrap_err().kind,
        crate::error::GbErrorKind::InvalidInput
    );
    assert!(std::fs::symlink_metadata(r.path().join("link.txt")).unwrap().file_type().is_symlink(), "still a link");
    assert_eq!(
        save(&api, id, &r, "b.bin", "x", &base(&r, "b.bin")).await.unwrap_err().kind,
        crate::error::GbErrorKind::InvalidInput
    );
}

#[tokio::test]
async fn a_bom_and_utf16_file_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write_bytes("u16.txt", &[0xFF, 0xFE, b'h', 0, b'i', 0, b'\n', 0]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    save(&api, id, &r, "u16.txt", "hé\n", &base(&r, "u16.txt")).await.unwrap();
    assert_eq!(std::fs::read(r.path().join("u16.txt")).unwrap(), [0xFF, 0xFE, b'h', 0, 0xE9, 0, b'\n', 0]);
}

#[test]
fn a_save_leaves_the_staging_log_alone() {
    let s = WriteWorktreeFile {
        path: "a".into(),
        text: String::new(),
        base: String::new(),
        suggestion: false,
        checked: Default::default(),
    };
    assert_eq!(s.staging(), Staging::Keep);
}

#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn paths_outside_the_worktree_or_into_dot_git_are_refused() {
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("x"), "out\n").unwrap();
    let r = repo();
    std::os::unix::fs::symlink(outside.path(), r.path().join("linkdir")).unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let abs = outside.path().join("x").display().to_string();
    let b = crate::blob::worktree_id(r.hash(), b"out\n");
    for p in ["../x", abs.as_str(), ".git/config", "linkdir/x"] {
        assert!(save(&api, id, &r, p, "pwned\n", &b).await.is_err(), "{p}");
    }
    assert_eq!(std::fs::read_to_string(outside.path().join("x")).unwrap(), "out\n");
}

#[tokio::test]
async fn a_read_only_or_missing_file_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let b = base(&r, "a.txt");
    crate::platform::fs::set_mode(r.path().join("a.txt"), 0o444).unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = save(&api, id, &r, "a.txt", "x\n", &b).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::InvalidInput);
    assert!(err.message.contains("read-only"), "{}", err.message);
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a\n");
    let err = save(&api, id, &r, "gone.txt", "x", &b).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
}

async fn create(api: &Api, id: u32, r: &TestRepo, path: &str) -> Result<Value, crate::error::GbError> {
    call(api, "createWorktreeFile", json!({ "repo": id, "worktree": wt(r.path()), "path": path })).await
}

/// An empty file, its new folders made; Undo removes the file and the folders it made
/// (not one that was there), Redo makes them again.
#[tokio::test]
async fn a_created_file_and_its_new_folders_undo_and_redo() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("docs/keep.txt", "k\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = create(&api, id, &r, "docs/new/deep/x.md").await.unwrap();
    assert_eq!(std::fs::read(r.path().join("docs/new/deep/x.md")).unwrap(), b"");
    assert_eq!(res["outcome"]["hash"], crate::blob::worktree_id(r.hash(), b""));
    assert_eq!(res["journal"]["undo"]["label"], "create docs/new/deep/x.md");
    let unstaged: Vec<&str> =
        res["wip"]["unstaged"]["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert!(unstaged.contains(&"docs/new/deep/x.md"), "{unstaged:?}");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert!(!r.path().join("docs/new").exists(), "undo removes the file and the folders it made");
    assert_eq!(std::fs::read_to_string(r.path().join("docs/keep.txt")).unwrap(), "k\n", "an existing folder stays");
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!(std::fs::read(r.path().join("docs/new/deep/x.md")).unwrap(), b"");
}

/// A save right after the create (Ctrl+S on the new file) never merges into the create's
/// entry: one Undo puts back the empty file, the next removes it.
#[tokio::test]
async fn a_save_after_a_create_is_its_own_undo_step() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let created = create(&api, id, &r, "n/x.md").await.unwrap();
    let entry = created["journal"]["undo"]["entry"].as_u64().unwrap();
    for text in ["one\n", "two\n"] {
        let saved = save(&api, id, &r, "n/x.md", text, &base(&r, "n/x.md")).await.unwrap();
        assert_eq!(saved["journal"]["undo"]["label"], "save n/x.md");
        assert_ne!(saved["journal"]["undo"]["entry"].as_u64(), Some(entry), "not merged into the create");
    }
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read(r.path().join("n/x.md")).unwrap(), b"", "first Undo: the empty file");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert!(!r.path().join("n").exists(), "second Undo: the create");
}

/// Refused before anything is written or journaled.
#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn create_refuses_existing_outside_and_git_paths() {
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let r = repo();
    std::os::unix::fs::symlink(outside.path(), r.path().join("linkdir")).unwrap();
    std::fs::create_dir(r.path().join("inner")).unwrap();
    r.git(&["-C", "inner", "init", "-q"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let abs = outside.path().join("x").display().to_string();
    for p in [
        "a.txt",
        "../x",
        "a/../../x",
        abs.as_str(),
        ".git/x",
        "sub/.git/x",
        "linkdir/x",
        "a.txt/x",
        "inner/x",
        "",
        "d/",
    ] {
        let err = create(&api, id, &r, p).await.unwrap_err();
        assert_eq!(err.kind, crate::error::GbErrorKind::InvalidInput, "{p}: {}", err.message);
    }
    assert_eq!(create(&api, id, &r, "a.txt").await.unwrap_err().message, "a.txt already exists");
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    assert!(!r.path().join("sub").exists() && !r.path().join("a").exists());
    let state = call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert!(state["undo"]["entry"].is_null(), "a refused create leaves no journal entry: {state}");
}

#[tokio::test]
async fn a_latin1_file_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write_bytes("l1.txt", b"caf\xE9\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    save(&api, id, &r, "l1.txt", "caf\u{e9} au lait\n", &base(&r, "l1.txt")).await.unwrap();
    assert_eq!(std::fs::read(r.path().join("l1.txt")).unwrap(), b"caf\xE9 au lait\n");
}

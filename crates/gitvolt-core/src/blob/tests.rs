use super::*;
use crate::testing::{TestRepo, fixtures};

fn oid(s: &str) -> ObjectId {
    ObjectId::from_hex(s.as_bytes()).unwrap()
}

fn setup() -> (TestRepo, gix::Repository) {
    let r = TestRepo::new();
    fixtures::details(&r);
    let repo = gix::open(r.path()).unwrap();
    (r, repo)
}

fn object(r: &TestRepo, spec: &str) -> Side {
    Side::Object(oid(&r.git(&["rev-parse", spec])))
}

#[test]
fn decodes_utf16_bom_and_latin1_and_flags_eol_only() {
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend("h\u{e9}llo\r\n".encode_utf16().flat_map(u16::to_le_bytes));
    let d = decode_blob(&utf16, None);
    assert_eq!((d.text.as_deref(), d.encoding.as_str(), d.eol), (Some("h\u{e9}llo\r\n"), "UTF-16LE", Eol::Crlf));
    assert!(!d.binary, "a UTF-16 BOM wins over the NUL heuristic");
    let l = decode_blob(b"caf\xe9 cr\xe8me\n", None);
    assert_eq!((l.text.as_deref(), l.encoding.as_str()), (Some("caf\u{e9} cr\u{e8}me\n"), "ISO-8859-1"));
    let b = decode_blob(b"x\0y", None);
    assert!(b.binary && b.text.is_none());
    let bom = decode_blob(b"\xEF\xBB\xBFhi\n", None);
    assert_eq!((bom.text.as_deref(), bom.encoding.as_str()), (Some("hi\n"), "UTF-8 BOM"));
    assert_eq!(decode_blob(&utf16[2..], Some("UTF-16LE")).text.as_deref(), Some("h\u{e9}llo\r\n"));
    assert!(eol_only_change("a\r\nb\r\n", "a\nb\n"));
    assert!(!eol_only_change("a\nb\n", "a\nb\n"));
    assert!(!eol_only_change("a\r\n", "b\n"));
    assert_eq!(detect_eol("a\r\nb\n"), Eol::Mixed);
    assert_eq!(detect_eol("no newline"), Eol::None);
}

#[test]
fn worktree_id_is_the_blob_id_of_the_raw_bytes() {
    use gix::hash::Kind::{Sha1, Sha256};
    assert_eq!(worktree_id(Sha1, b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    assert_eq!(worktree_id(Sha1, b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
    assert_eq!(worktree_id(Sha256, b""), "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813");
    assert_eq!(worktree_id(Sha256, b"hello\n"), "2cf8d83d9ee29543b34a87727421fdecb7e3f3a183d337639025de576db9ebb4");
}

#[test]
fn parses_check_attr_output() {
    assert_eq!(parse_check_attr(b"a.txt\0working-tree-encoding\0UTF-16LE\0").as_deref(), Some("UTF-16LE"));
    for v in ["unspecified", "unset", "set"] {
        assert_eq!(parse_check_attr(format!("a.txt\0working-tree-encoding\0{v}\0").as_bytes()), None);
    }
    let attrs = |text: &str, filter: &str| {
        format!(
            "a.txt\0working-tree-encoding\0UTF-16LE\0a.txt\0text\0{text}\0a.txt\0eol\0unspecified\0a.txt\0crlf\0unspecified\0a.txt\0ident\0unspecified\0a.txt\0filter\0{filter}\0"
        )
    };
    assert_eq!(
        parse_worktree_attrs(attrs("unspecified", "unspecified").as_bytes()),
        (Some("UTF-16LE".into()), false, false)
    );
    assert!(!parse_worktree_attrs(attrs("unset", "unspecified").as_bytes()).1, "-text converts nothing");
    for (text, filter) in [("set", "unspecified"), ("auto", "unspecified"), ("unspecified", "redact")] {
        assert!(parse_worktree_attrs(attrs(text, filter).as_bytes()).1, "{text} {filter}");
    }
    assert_eq!(
        parse_worktree_attrs(attrs("unset", "lfs").as_bytes()),
        (Some("UTF-16LE".into()), false, true),
        "an LFS file is compared as it is"
    );
}

#[test]
fn text_eol_image_and_binary_sides_of_the_rename_commit() {
    let (r, repo) = setup();
    let text = diff_contents(
        &repo,
        "docs/manual.txt",
        &object(&r, "HEAD^1^1:docs/guide.txt"),
        &object(&r, "HEAD^1:docs/manual.txt"),
        false,
    )
    .unwrap();
    let new = text.new.unwrap();
    assert_eq!(
        (new.encoding.as_str(), new.eol, new.binary, text.image, text.eol_only),
        ("UTF-8", Eol::Lf, false, false, false)
    );
    assert!(new.text.unwrap().contains("Step two, revised."));

    let crlf =
        diff_contents(&repo, "crlf.txt", &object(&r, "HEAD^1^1:crlf.txt"), &object(&r, "HEAD^1:crlf.txt"), false)
            .unwrap();
    assert!(crlf.eol_only);
    assert_eq!((crlf.old.unwrap().eol, crlf.new.unwrap().eol), (Eol::Crlf, Eol::Lf));

    let png = diff_contents(&repo, "logo.png", &object(&r, "HEAD^1^1:logo.png"), &object(&r, "HEAD^1:logo.png"), false)
        .unwrap();
    assert!(png.image);
    let new = png.new.unwrap();
    assert!(new.binary && new.text.is_none() && new.raw);
    assert_eq!(
        &raw_bytes(&repo, "logo.png", &object(&r, "HEAD^1:logo.png"), MAX_FORCED_BYTES).unwrap()[..4],
        b"\x89PNG"
    );

    let bin = diff_contents(&repo, "data.bin", &object(&r, "HEAD^1^1:data.bin"), &object(&r, "HEAD^1:data.bin"), false)
        .unwrap();
    let (old, new) = (bin.old.unwrap(), bin.new.unwrap());
    assert!(old.binary && !old.raw, "only images are read raw");
    assert_eq!((old.size, new.size), (9, 10));
}

/// A raster image converted to an SVG (a paired format change, diff.rs): the old side is a
/// raster image by its own path, so it's read raw for the image diff.
#[test]
fn a_format_change_reads_the_old_side_by_its_own_path() {
    let (r, repo) = setup();
    let (png, svg) = (object(&r, "HEAD^1:logo.png"), object(&r, "HEAD^1:icon.svg"));
    let plain = diff_contents(&repo, "icon.svg", &png, &svg, false).unwrap();
    assert!(!plain.image && !plain.old.unwrap().raw);
    let renamed = diff_contents_renamed(&repo, "icon.svg", Some("logo.png"), &png, &svg, false).unwrap();
    assert!(renamed.image);
    assert!(renamed.old.unwrap().raw);
    assert!(renamed.new.unwrap().text.unwrap().contains("<svg"), "the SVG side stays text");
    let to_text = diff_contents_renamed(&repo, "notes.txt", Some("logo.png"), &png, &svg, false).unwrap();
    assert!(!to_text.image, "an image renamed to anything but an image type isn't an image diff");
}

/// Audio, video and fonts have a binary side read raw for the player or font preview; a text
/// side (a Git LFS pointer) stays text, and the binary side against it isn't read raw.
#[test]
fn media_sides_are_read_raw() {
    let (r, repo) = setup();
    for path in ["a/clip.WEBM", "song.mp3", "tone.ogg", "Font.woff2", "x.ttf"] {
        assert!(is_media_path(path), "{path}");
    }
    for path in ["logo.png", "notes.txt", "mp3", "archive.mp3.zip"] {
        assert!(!is_media_path(path), "{path}");
    }
    let bin = object(&r, "HEAD^1:data.bin");
    let font = diff_contents(&repo, "fonts/Sans.ttf", &Side::Absent, &bin, false).unwrap();
    assert!(font.media && !font.image);
    assert!(font.new.unwrap().raw);
    assert_eq!(&raw_bytes(&repo, "fonts/Sans.ttf", &bin, MAX_FORCED_BYTES).unwrap()[..4], b"BIN\0");
    let pointer = object(&r, "HEAD^1:docs/manual.txt");
    let lfs = diff_contents(&repo, "song.mp3", &bin, &pointer, false).unwrap();
    let (old, new) = (lfs.old.unwrap(), lfs.new.unwrap());
    assert!(lfs.media && old.binary && !old.raw, "nothing plays against a text side");
    assert!(new.text.is_some() && !new.raw, "a text side isn't read raw");
    let both = diff_contents(&repo, "song.mp3", &bin, &bin, false).unwrap();
    assert!(both.old.unwrap().raw && both.new.unwrap().raw);
    let plain = diff_contents(&repo, "data.bin", &Side::Absent, &bin, false).unwrap();
    assert!(!plain.media && !plain.new.unwrap().raw);
}

/// A PDF's sides are read raw for the UI's page view, a plain-ASCII one too; a binary with
/// any other extension isn't.
#[test]
fn pdf_sides_are_read_raw() {
    let r = TestRepo::new();
    r.write_bytes("survey.pdf", b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<<>>\nendobj\n");
    r.write("plain.PDF", "%PDF-1.4\n1 0 obj\n<<>>\nendobj\n");
    r.git(&["add", "--", "survey.pdf", "plain.PDF"]);
    r.commit("Add the survey");
    let repo = gix::open(r.path()).unwrap();
    let added = diff_contents(&repo, "survey.pdf", &Side::Absent, &object(&r, "HEAD:survey.pdf"), false).unwrap();
    assert!(added.pdf && !added.image && added.new.unwrap().raw);
    let plain = diff_contents(&repo, "plain.PDF", &Side::Absent, &object(&r, "HEAD:plain.PDF"), false).unwrap();
    let side = plain.new.unwrap();
    assert!(plain.pdf && !side.binary && side.raw, "sniffed as text, read raw");
    assert_eq!(&raw_bytes(&repo, "plain.PDF", &object(&r, "HEAD:plain.PDF"), MAX_FORCED_BYTES).unwrap()[..5], b"%PDF-");
    let named = diff_contents(&repo, "survey.bin", &Side::Absent, &object(&r, "HEAD:survey.pdf"), false).unwrap();
    assert!(!named.pdf && !named.new.unwrap().raw);
    // A Git LFS pointer named .pdf isn't one: it stays text, without bytes.
    r.write("big.pdf", "version https://git-lfs.github.com/spec/v1\noid sha256:4d7a\nsize 12345\n");
    r.git(&["add", "--", "big.pdf"]);
    r.commit("Add a pointer");
    let pointer = diff_contents(&repo, "big.pdf", &Side::Absent, &object(&r, "HEAD:big.pdf"), false).unwrap();
    let side = pointer.new.unwrap();
    assert!(pointer.pdf && side.text.is_some() && !side.raw);
}

#[test]
fn large_files_need_force() {
    let (r, repo) = setup();
    let big = object(&r, "HEAD^1:big.txt");
    let gated = diff_contents(&repo, "big.txt", &Side::Absent, &big, false).unwrap();
    assert!(gated.too_large);
    assert!(gated.old.is_none());
    let side = gated.new.unwrap();
    assert!(side.size > LARGE_FILE_BYTES && side.text.is_none());
    let forced = diff_contents(&repo, "big.txt", &Side::Absent, &big, true).unwrap();
    assert!(!forced.too_large);
    assert!(forced.new.unwrap().text.unwrap().starts_with("line 00000 of the big file\n"));
}

#[test]
fn at_commit_reads_the_tree_and_decodes_legacy_encodings() {
    let (r, repo) = setup();
    let head = oid(&r.git(&["rev-parse", "HEAD"]));
    // "Open in…" copies: the bytes as stored, refused above the limit.
    assert_eq!(side_bytes(&repo, "latin1.txt", &Side::AtCommit(head), 64).unwrap(), b"caf\xe9 cr\xe8me br\xfbl\xe9e\n");
    let too_big = side_bytes(&repo, "latin1.txt", &Side::AtCommit(head), 8).unwrap_err();
    assert_eq!(too_big.kind, GbErrorKind::InvalidInput);
    assert!(too_big.message.contains("too large"), "{}", too_big.message);
    let latin1 = diff_contents(&repo, "latin1.txt", &Side::Absent, &Side::AtCommit(head), false).unwrap().new.unwrap();
    assert_eq!(
        (latin1.text.as_deref(), latin1.encoding.as_str()),
        (Some("caf\u{e9} cr\u{e8}me br\u{fb}l\u{e9}e\n"), "ISO-8859-1")
    );
    let utf16 = diff_contents(&repo, "utf16.txt", &Side::Absent, &Side::AtCommit(head), false).unwrap().new.unwrap();
    assert_eq!((utf16.text.as_deref(), utf16.encoding.as_str()), (Some("h\u{e9}llo w\u{f6}rld\n"), "UTF-16LE"));
    let missing = diff_contents(&repo, "nope.txt", &Side::Absent, &Side::AtCommit(head), false).unwrap_err();
    assert_eq!(missing.kind, GbErrorKind::NotFound);
}

#[test]
fn submodule_sides_are_synthesized() {
    let (_r, repo) = setup();
    let a = "a".repeat(40);
    let c = diff_contents(&repo, "vendor/lib", &Side::Submodule(a.clone()), &Side::Absent, false).unwrap();
    assert_eq!(c.old.unwrap().text, Some(format!("Subproject commit {a}\n")));
}

/// Each side names its commit's subject, read from the submodule's own repository; a commit
/// it doesn't have (or a submodule never cloned) shows the commit alone.
#[test]
fn submodule_sides_name_their_commits_subjects() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let repo = gix::open(r.path()).unwrap();
    let parser = r.path().join("vendor/parser");
    let (new, old) = (r.git_in(&parser, &["rev-parse", "HEAD"]), r.git_in(&parser, &["rev-parse", "HEAD~1"]));
    let c = diff_contents(&repo, "vendor/parser", &Side::Submodule(old.clone()), &Side::Submodule(new.clone()), false)
        .unwrap();
    assert_eq!(c.old.unwrap().text, Some(format!("Subproject commit {old}\nStart the parser\n")));
    assert_eq!(c.new.unwrap().text, Some(format!("Subproject commit {new}\nParse the header\n")));
    // At a commit: the gitlink in its tree.
    let head = ObjectId::from_hex(r.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap();
    let c = diff_contents(&repo, "vendor/parser", &Side::Absent, &Side::AtCommit(head), false).unwrap();
    assert_eq!(c.new.unwrap().text, Some(format!("Subproject commit {new}\nParse the header\n")));
    let missing = r.made_up_oid('c');
    let c = diff_contents(&repo, "vendor/parser", &Side::Submodule(missing.clone()), &Side::Absent, false).unwrap();
    assert_eq!(c.old.unwrap().text, Some(format!("Subproject commit {missing}\n")));
    let theme = r.git(&["rev-parse", "HEAD:vendor/theme"]);
    let c = diff_contents(&repo, "vendor/theme", &Side::Submodule(theme.clone()), &Side::Absent, false).unwrap();
    assert_eq!(c.old.unwrap().text, Some(format!("Subproject commit {theme}\n")), "never cloned: no subject");
}

#[test]
fn worktree_side_reads_files_and_rejects_escapes() {
    let (r, repo) = setup();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let wt = |enc: Option<&str>| Side::Worktree {
        root: root.clone(),
        encoding: enc.map(str::to_string),
        converts: false,
        lfs: false,
    };
    let manual = diff_contents(&repo, "docs/manual.txt", &Side::Absent, &wt(None), false).unwrap();
    assert!(manual.new.unwrap().text.unwrap().contains("Step four (unstaged)."));

    std::fs::write(r.root().join("outside.txt"), "secret").unwrap();
    for bad in ["../outside.txt", "/etc/passwd", ".git/config", "docs/../../outside.txt", ""] {
        let err = diff_contents(&repo, bad, &Side::Absent, &wt(None), false).unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{bad:?}");
    }
    // Symlinks: Unix only (Windows needs privileges for them).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(r.root(), r.path().join("escape")).unwrap();
        let err = diff_contents(&repo, "escape/outside.txt", &Side::Absent, &wt(None), false).unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "a symlinked directory must not lead outside");

        std::os::unix::fs::symlink("docs/manual.txt", r.path().join("link.txt")).unwrap();
        let link = diff_contents(&repo, "link.txt", &Side::Absent, &wt(None), false).unwrap().new.unwrap();
        assert_eq!(link.text.as_deref(), Some("docs/manual.txt"), "a symlink shows its target, as git stores it");
    }

    let bytes: Vec<u8> = "hi\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
    std::fs::write(r.path().join("w16.txt"), bytes).unwrap();
    let w = diff_contents(&repo, "w16.txt", &Side::Absent, &wt(Some("UTF-16LE")), false).unwrap().new.unwrap();
    assert_eq!((w.text.as_deref(), w.encoding.as_str()), (Some("hi\n"), "UTF-16LE"));
}

#[test]
fn safe_join_rejects_git_dir_aliases_and_malformed_paths() {
    let (r, repo) = setup();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    // Symlinks: Unix only (Windows needs privileges for them).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(".git", r.path().join("x")).unwrap();
        let wt = Side::Worktree { root: root.clone(), encoding: None, converts: false, lfs: false };
        let err = diff_contents(&repo, "x/config", &Side::Absent, &wt, false).unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "a symlink to .git must not expose it");
        let err = safe_join(&root, "x/config").unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "nor through safe_join directly");
    }
    let _ = &repo;
    for bad in [
        ".GIT/config",
        ".Git/HEAD",
        ".git./config",
        ".git /config",
        ".git. . /config",
        "GIT~1/config",
        "git~1/config",
        ".g\u{200C}it/config",
        "docs/.git",
        "docs/",
        "docs/.",
        "docs/./manual.txt",
        "docs//manual.txt",
        "docs/manual.txt\0",
        "do\0cs/manual.txt",
    ] {
        let err = safe_join(&root, bad).unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{bad:?}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("docs", r.path().join("d")).unwrap();
        assert_eq!(
            safe_join(&root, "d/manual.txt").unwrap(),
            root.join("docs/manual.txt"),
            "the returned path walks real directories"
        );
    }
    // Windows spellings: a backslash `..`, a drive, a drive-relative path.
    for bad in ["docs\\..\\..\\outside.txt", "C:\\x", "C:x"] {
        if cfg!(windows) {
            assert_eq!(safe_join(&root, bad).unwrap_err().kind, GbErrorKind::InvalidInput, "{bad:?}");
        }
    }
    assert_eq!(
        safe_join(&root, ".gitignore-like.txt").unwrap(),
        root.join(".gitignore-like.txt"),
        "only .git itself is special"
    );
}

/// The size check reads `metadata`, then the read happens; a file growing in
/// between (a log being written) must not get past the limit.
#[test]
fn worktree_reads_are_bounded_after_the_size_check() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("grows.log");
    std::fs::write(&f, b"0123456789").unwrap();
    assert_eq!(read_bounded(&f, 10).unwrap(), Some(b"0123456789".to_vec()), "exactly the limit is fine");
    assert_eq!(read_bounded(&f, 9).unwrap(), None, "more than the limit is refused, not read whole");
    let repo = gix::open(TestRepo::new().path()).unwrap();
    let grown = Resolved::File { path: f, encoding: None };
    assert!(grown.bytes(&repo, 4).unwrap().is_none());
}

/// What git compares a worktree file as: its clean form (`git add`'s), through the requests
/// the diff viewer sends.
mod clean {
    use crate::testing::{TestRepo, fixtures};
    use crate::write::test_support::{api, call, open, repo, wt};
    use serde_json::{Value, json};

    async fn wip_contents(r: &TestRepo, path: &str) -> Value {
        let data = tempfile::tempdir().unwrap();
        let api = api(data.path());
        let id = open(&api, r).await;
        let index = r.git(&["rev-parse", &format!(":{path}")]);
        call(&api, "diffContents", json!({ "repo": id, "path": path, "old": { "kind": "object", "oid": index }, "new": { "kind": "worktree", "worktree": wt(r.path()) }, "force": false })).await.unwrap()
    }

    fn lines(eol: &str, edited: bool) -> String {
        (1..=10)
            .map(|i| if edited && i == 5 { format!("line 05 edited{eol}") } else { format!("line {i:02}{eol}") })
            .collect()
    }

    /// The text git compares: only the edited line differs from the index. The side still
    /// reports the file's own line endings and the hash of its bytes (the save base).
    #[tokio::test]
    async fn an_autocrlf_files_worktree_side_is_its_clean_text() {
        let r = TestRepo::new();
        fixtures::wip_crlf(&r);
        let c = wip_contents(&r, "auto.txt").await;
        assert_eq!(c["old"]["text"], lines("\n", false));
        assert_eq!(c["new"]["text"], lines("\n", true));
        assert_eq!((c["new"]["eol"].as_str(), c["eolOnly"].as_bool()), (Some("crlf"), Some(false)));
        let raw = std::fs::read(r.path().join("auto.txt")).unwrap();
        assert_eq!(c["new"]["hash"], super::worktree_id(r.hash(), &raw));
        assert_eq!(c["new"].get("filtered"), None, "only line endings were converted: still editable");
        let same = wip_contents(&r, "same.txt").await;
        assert_eq!(same["new"]["text"], same["old"]["text"], "CRLF alone isn't a change");
        assert_eq!(same["eolOnly"], false);
    }

    /// `-text`: no conversion, so its CRLF stays in the text (and in the index).
    #[tokio::test]
    async fn a_minus_text_file_is_compared_byte_for_byte() {
        let r = TestRepo::new();
        fixtures::wip_crlf(&r);
        let c = wip_contents(&r, "raw.txt").await;
        assert_eq!(c["old"]["text"], lines("\r\n", false));
        assert_eq!(c["new"]["text"], lines("\r\n", true));
    }

    /// `.gitattributes` `* text=auto eol=crlf`, no autocrlf: the same clean text; a binary
    /// file (`text=auto` leaves it alone) keeps its bytes.
    #[tokio::test]
    async fn gitattributes_text_auto_eol_crlf() {
        let r = repo();
        r.write(".gitattributes", "* text=auto eol=crlf\n");
        r.write("t.txt", &lines("\n", false));
        r.write_bytes("b.bin", b"\0bin\r\nary\r\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "attrs"]);
        std::fs::remove_file(r.path().join("t.txt")).unwrap();
        r.git(&["checkout", "--", "t.txt"]);
        assert!(std::fs::read_to_string(r.path().join("t.txt")).unwrap().contains("\r\n"), "checked out as CRLF");
        r.write("t.txt", &lines("\r\n", true));
        let c = wip_contents(&r, "t.txt").await;
        assert_eq!(c["new"]["text"], lines("\n", true));
        assert_eq!(c["new"]["eol"], "crlf");
        r.write_bytes("b.bin", b"\0bin\r\nARY\r\n");
        let b = wip_contents(&r, "b.bin").await;
        assert_eq!((b["new"]["binary"].as_bool(), b["new"]["size"].as_u64()), (Some(true), Some(11)));
    }

    /// A file committed with CRLF before autocrlf was set: git leaves its CRs alone (they're
    /// in the index), so the comparison keeps them too.
    #[tokio::test]
    async fn crlf_already_in_the_index_is_not_converted() {
        let r = repo();
        r.write("w.txt", &lines("\r\n", false));
        r.git(&["add", "w.txt"]);
        r.git(&["commit", "-q", "-m", "w"]);
        r.git(&["config", "core.autocrlf", "true"]);
        r.write("w.txt", &lines("\r\n", true));
        let c = wip_contents(&r, "w.txt").await;
        assert_eq!(c["new"]["text"], lines("\r\n", true));
    }

    /// A clean filter (`filter=`) runs as `git add` would run it. Its text isn't the file's
    /// any more, so the side is marked `filtered` (read-only).
    #[cfg(unix)] // gix runs the filter driver without git's sh and sed on PATH
    #[tokio::test]
    async fn a_clean_filter_runs_and_marks_the_side_filtered() {
        let r = repo();
        r.git(&["config", "filter.redact.clean", "sed s/hunter2/REDACTED/"]);
        r.git(&["config", "filter.redact.smudge", "cat"]);
        r.write(".gitattributes", "s.txt filter=redact\n");
        r.write("s.txt", "user ada\npass hunter2\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "s"]);
        assert_eq!(r.git(&["show", ":s.txt"]), "user ada\npass REDACTED");
        r.write("s.txt", "user grace\npass hunter2\n");
        let c = wip_contents(&r, "s.txt").await;
        assert_eq!(c["new"]["text"], "user grace\npass REDACTED\n");
        assert_eq!(c["new"]["filtered"], true);
    }

    /// `working-tree-encoding`: the text was already decoded from the file's encoding; its
    /// clean form (UTF-8, LF) is the same text, so the side stays editable.
    #[tokio::test]
    async fn a_working_tree_encoding_file_stays_editable() {
        let r = repo();
        r.write(".gitattributes", "w16.txt working-tree-encoding=UTF-16LE eol=crlf\n");
        let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        r.write_bytes("w16.txt", &utf16("h\u{e9}\r\nyo\r\n"));
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "w16"]);
        r.write_bytes("w16.txt", &utf16("h\u{e9}\r\nyo!\r\n"));
        let c = wip_contents(&r, "w16.txt").await;
        assert_eq!(c["old"]["text"], "h\u{e9}\nyo\n");
        assert_eq!(
            (c["new"]["text"].as_str(), c["new"]["encoding"].as_str()),
            (Some("h\u{e9}\nyo!\n"), Some("UTF-16LE"))
        );
        assert_eq!(c["new"].get("filtered"), None);
    }

    /// An LFS file in the working tree (its real bytes) against its staged pointer: both sides
    /// are the real file, so only the edit shows, and the side stays editable.
    #[tokio::test]
    async fn an_lfs_files_worktree_side_is_compared_as_it_is() {
        use crate::lfs::tests::{OID, pointer_text};
        let r = repo();
        r.write(".gitattributes", "*.psd filter=lfs diff=lfs merge=lfs -text\n");
        r.write("art.psd", &pointer_text(OID, 5));
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "lfs"]);
        let store = r.path().join(".git/lfs/objects/4d/7a");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join(OID), "hello").unwrap();
        r.write("art.psd", "hello, edited");
        let c = wip_contents(&r, "art.psd").await;
        assert_eq!((c["old"]["text"].as_str(), c["new"]["text"].as_str()), (Some("hello"), Some("hello, edited")));
        assert_eq!(c["old"]["lfs"]["downloaded"], true);
        assert_eq!((c["new"].get("lfs"), c["new"].get("filtered")), (None, None));
    }

    /// With `core.autocrlf` on, an LFS file still isn't run through a clean filter (git-lfs
    /// would hash it and write it into the store during a read): a stand-in `filter.lfs.clean`
    /// that leaves a mark shows it never runs.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_lfs_file_is_never_cleaned_even_with_autocrlf() {
        use crate::lfs::tests::{OID, pointer_text};
        let r = repo();
        let mark = r.root().join("cleaned");
        r.write(".gitattributes", "*.psd filter=lfs diff=lfs merge=lfs -text\n");
        r.write("art.psd", &pointer_text(OID, 5));
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "lfs"]);
        r.git(&["config", "core.autocrlf", "true"]);
        r.git(&["config", "filter.lfs.clean", &format!("tee {}", mark.display())]);
        let store = r.path().join(".git/lfs/objects/4d/7a");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join(OID), "hello").unwrap();
        r.write("art.psd", "hello\r\nedited\r\n");
        let c = wip_contents(&r, "art.psd").await;
        assert_eq!(c["new"]["text"], "hello\r\nedited\r\n", "compared as it is");
        assert!(!mark.exists(), "the clean filter never ran");
        // The stand-in does run when the pipeline is asked: the check above means something.
        let _ = super::clean_bytes(&gix::open(r.path()).unwrap(), "art.psd", b"x\r\n");
        assert!(mark.exists(), "the stand-in filter leaves its mark when it runs");
    }

    /// The WIP lists are git's: a CRLF-only file isn't listed, the edited one is +1 −1.
    #[tokio::test]
    async fn the_unstaged_list_agrees_with_git_status() {
        let r = TestRepo::new();
        fixtures::wip_crlf(&r);
        let data = tempfile::tempdir().unwrap();
        let api = api(data.path());
        let id = open(&api, &r).await;
        let list = call(
            &api,
            "fileList",
            json!({ "repo": id, "spec": { "kind": "wip", "worktree": wt(r.path()), "staged": false } }),
        )
        .await
        .unwrap();
        let rows: Vec<(String, u64, u64)> = list["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["path"].as_str().unwrap().to_string(),
                    f["additions"].as_u64().unwrap(),
                    f["deletions"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(rows, [("auto.txt".to_string(), 1, 1), ("raw.txt".to_string(), 1, 1)]);
    }
}

/// LFS and media together: a pointer that isn't downloaded carries no bytes (the UI shows
/// "not downloaded", never a player for the pointer); a downloaded one carries its real bytes.
#[test]
fn an_lfs_media_file_carries_its_real_bytes_only() {
    use crate::lfs::tests::{OID, pointer_text};
    let r = TestRepo::new();
    let real = b"ID3\x00\x01real audio";
    r.write(".gitattributes", "*.mp3 filter=lfs diff=lfs merge=lfs -text\n");
    r.write("song.mp3", &pointer_text(OID, real.len() as u64));
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "song"]);
    let repo = gix::open(r.path()).unwrap();
    let stored = object(&r, "HEAD:song.mp3");
    let missing = diff_contents(&repo, "song.mp3", &Side::Absent, &stored, false).unwrap();
    let side = missing.new.unwrap();
    assert!(missing.media && missing.lfs);
    assert_eq!((side.raw, side.text, side.lfs.map(|l| l.downloaded)), (false, None, Some(false)));
    assert_eq!(
        raw_bytes(&repo, "song.mp3", &stored, MAX_FORCED_BYTES).unwrap_err().kind,
        GbErrorKind::NotFound,
        "never the pointer as the file"
    );
    let object = crate::lfs::object_path(&crate::lfs::storage_dir(&repo), OID);
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    std::fs::write(&object, real).unwrap();
    let got = diff_contents(&repo, "song.mp3", &Side::Absent, &stored, false).unwrap().new.unwrap();
    assert!(got.raw && got.binary && got.lfs.unwrap().downloaded);
    assert_eq!(raw_bytes(&repo, "song.mp3", &stored, MAX_FORCED_BYTES).unwrap(), real);
}

/// LFS and PDFs: a downloaded LFS PDF is its real file (bytes, pages); one that isn't
/// downloaded carries nothing but its LFS facts.
#[test]
fn an_lfs_pdf_carries_its_real_bytes_only() {
    use crate::lfs::tests::{OID, pointer_text};
    let r = TestRepo::new();
    let real = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<<>>\nendobj\n";
    r.write(".gitattributes", "*.pdf filter=lfs diff=lfs merge=lfs -text\n");
    r.write("survey.pdf", &pointer_text(OID, real.len() as u64));
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "pdf"]);
    let repo = gix::open(r.path()).unwrap();
    let stored = object(&r, "HEAD:survey.pdf");
    let missing = diff_contents(&repo, "survey.pdf", &Side::Absent, &stored, false).unwrap();
    assert!(missing.pdf && missing.lfs);
    let side = missing.new.unwrap();
    assert_eq!((side.raw, side.text, side.lfs.map(|l| l.downloaded)), (false, None, Some(false)));
    let object = crate::lfs::object_path(&crate::lfs::storage_dir(&repo), OID);
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    std::fs::write(&object, real).unwrap();
    let got = diff_contents(&repo, "survey.pdf", &Side::Absent, &stored, false).unwrap().new.unwrap();
    assert!(got.raw);
    assert_eq!(raw_bytes(&repo, "survey.pdf", &stored, MAX_FORCED_BYTES).unwrap(), real);
}

/// Git LFS: a pointer blob (or a working-tree file checked out as one) reads as its real file
/// from the local store; not downloaded, it has no contents, only its LFS facts.
#[test]
fn lfs_pointers_read_as_their_real_files() {
    use crate::lfs::tests::{OID, pointer_text};
    let r = TestRepo::new();
    let real = "the real file\n";
    r.write("art.psd", &pointer_text(OID, real.len() as u64));
    r.git(&["add", "art.psd"]);
    r.git(&["commit", "-q", "-m", "pointer"]);
    let stored = object(&r, "HEAD:art.psd");
    // A repository that doesn't use LFS: a pointer is just a file, shown as its text.
    let plain =
        diff_contents(&gix::open(r.path()).unwrap(), "art.psd", &Side::Absent, &stored, false).unwrap().new.unwrap();
    assert_eq!((plain.text, plain.lfs), (Some(pointer_text(OID, real.len() as u64)), None));
    r.write(".gitattributes", "*.psd filter=lfs diff=lfs merge=lfs -text\n");
    r.git(&["add", ".gitattributes"]);
    r.git(&["commit", "-q", "-m", "lfs"]);
    let repo = gix::open(r.path()).unwrap();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let wt = Side::Worktree { root, encoding: None, converts: false, lfs: false };

    let missing = diff_contents(&repo, "art.psd", &Side::Absent, &stored, false).unwrap().new.unwrap();
    assert_eq!((missing.text.as_deref(), missing.size, missing.filtered), (None, real.len() as u64, false));
    let lfs = missing.lfs.unwrap();
    assert_eq!((lfs.oid.as_str(), lfs.downloaded), (OID, false));
    assert!(lfs.pointer.contains(&format!("oid sha256:{OID}")));
    assert_eq!(
        side_bytes(&repo, "art.psd", &Side::AtCommit(oid(&r.git(&["rev-parse", "HEAD"]))), 1024).unwrap_err().kind,
        GbErrorKind::NotFound,
        "never the pointer as the file"
    );

    let object = crate::lfs::object_path(&crate::lfs::storage_dir(&repo), OID);
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    std::fs::write(&object, real).unwrap();
    let got = diff_contents(&repo, "art.psd", &Side::Absent, &stored, false).unwrap().new.unwrap();
    assert_eq!((got.text.as_deref(), got.filtered), (Some(real), false));
    assert!(got.lfs.unwrap().downloaded);
    assert_eq!(
        side_bytes(&repo, "art.psd", &Side::AtCommit(oid(&r.git(&["rev-parse", "HEAD"]))), 1024).unwrap(),
        real.as_bytes()
    );
    // The working tree has the pointer (git-lfs isn't installed): the real file, read-only.
    let file = diff_contents(&repo, "art.psd", &stored, &wt, false).unwrap().new.unwrap();
    assert_eq!((file.text.as_deref(), file.filtered), (Some(real), true));
}

#[test]
fn forced_reads_have_a_hard_ceiling() {
    let (r, repo) = setup();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let huge = std::fs::File::create(r.path().join("huge.txt")).unwrap();
    huge.set_len(MAX_FORCED_BYTES + 1).unwrap(); // sparse: no bytes are written
    let wt = Side::Worktree { root, encoding: None, converts: false, lfs: false };
    let c = diff_contents(&repo, "huge.txt", &Side::Absent, &wt, true).unwrap();
    assert!(c.too_large, "even `force` refuses a side over MAX_FORCED_BYTES");
    let side = c.new.unwrap();
    assert_eq!(side.size, MAX_FORCED_BYTES + 1);
    assert!(side.text.is_none() && !side.raw);
}

/// An image, PDF or media file waits for "Load anyway" from `LARGE_PREVIEW_BYTES`, a text
/// file from `LARGE_FILE_BYTES`; a text side of a preview type is held to the text gate.
#[test]
fn previews_have_a_larger_gate_than_text() {
    let (r, repo) = setup();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let wt = Side::Worktree { root, encoding: None, converts: false, lfs: false };
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.resize(LARGE_FILE_BYTES as usize + 1, 7);
    r.write_bytes("shot.png", &png);
    let c = diff_contents(&repo, "shot.png", &Side::Absent, &wt, false).unwrap();
    let side = c.new.unwrap();
    assert!(!c.too_large && side.raw && side.size == LARGE_FILE_BYTES + 1, "over the text gate, under the preview one");
    assert_eq!(raw_bytes(&repo, "shot.png", &wt, MAX_FORCED_BYTES).unwrap(), png, "the file's bytes, as they are");
    png.resize(LARGE_PREVIEW_BYTES as usize + 1, 7);
    r.write_bytes("shot.png", &png);
    let c = diff_contents(&repo, "shot.png", &Side::Absent, &wt, false).unwrap();
    assert!(c.too_large && !c.new.unwrap().raw);
    assert!(!diff_contents(&repo, "shot.png", &Side::Absent, &wt, true).unwrap().too_large, "Load anyway");
    // A text file named .png (no NUL) shows as text, so the text gate holds it.
    r.write("notes.png", &"x".repeat(LARGE_FILE_BYTES as usize + 1));
    let c = diff_contents(&repo, "notes.png", &Side::Absent, &wt, false).unwrap();
    assert!(c.too_large && c.new.as_ref().unwrap().text.is_none());
    assert!(diff_contents(&repo, "notes.png", &Side::Absent, &wt, true).unwrap().new.unwrap().text.is_some());
    // A text file keeps the text gate.
    r.write("notes.txt", &"x".repeat(LARGE_FILE_BYTES as usize + 1));
    assert!(diff_contents(&repo, "notes.txt", &Side::Absent, &wt, false).unwrap().too_large);
    assert_eq!(raw_bytes(&repo, "missing.png", &wt, MAX_FORCED_BYTES).unwrap_err().kind, GbErrorKind::NotFound);
    assert_eq!(
        raw_bytes(&repo, "shot.png", &wt, 1024).unwrap_err().kind,
        GbErrorKind::InvalidInput,
        "over the limit, refused before it's read"
    );
}

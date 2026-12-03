use super::*;

const P1: &str = "1111111111111111111111111111111111111111";
const P2: &str = "2222222222222222222222222222222222222222";

fn raw(extra_headers: &str, msg: &[u8]) -> Vec<u8> {
    let mut v = format!(
        "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nparent {P1}\nparent {P2}\nauthor Ada Q. Lovelace <ada@example.com> 1700000000 +0100\ncommitter Grace Hopper <grace@example.com> 1700000600 -0500\n{extra_headers}\n"
    )
    .into_bytes();
    v.extend_from_slice(msg);
    v
}

#[test]
fn parses_headers_summary_and_body() {
    let c = parse_commit(&raw("", b"Fix the thing\n\nLonger explanation\nsecond line\n")).unwrap();
    assert_eq!(c.parents.iter().map(|p| p.to_string()).collect::<Vec<_>>(), vec![P1, P2]);
    assert_eq!(c.author.name, "Ada Q. Lovelace");
    assert_eq!(c.author.email, "ada@example.com");
    assert_eq!(c.author.time, 1_700_000_000);
    assert_eq!(c.committer.time, 1_700_000_600);
    assert_eq!(c.summary, "Fix the thing");
    assert_eq!(c.body, "Longer explanation\nsecond line");
    assert!(!c.signed);
}

#[test]
fn detects_multiline_gpgsig() {
    let sig = "gpgsig -----BEGIN PGP SIGNATURE-----\n \n abcdef\n -----END PGP SIGNATURE-----\n";
    let c = parse_commit(&raw(sig, b"Signed commit\n")).unwrap();
    assert!(c.signed);
    assert_eq!(c.summary, "Signed commit");
    assert_eq!(c.body, "");
}

#[test]
fn parses_latin1_message() {
    let c = parse_commit(&raw("encoding ISO-8859-1\n", b"caf\xe9 cr\xe8me\n")).unwrap();
    assert_eq!(c.summary, "café crème");
}

#[test]
fn legacy_encodings_decode_by_their_header() {
    let message = |enc: &str, bytes: &[u8]| parse_commit(&raw(&format!("encoding {enc}\n"), bytes)).unwrap().summary;
    assert_eq!(message("Shift_JIS", b"\x93\xfa\x96\x7b\x8c\xea\n"), "日本語");
    assert_eq!(message("EUC-KR", b"\xc7\xd1\xb1\xdb\n"), "한글");
    assert_eq!(message("koi8-r", b"\xf0\xd2\xc9\xd7\xc5\xd4\n"), "Привет");
    assert_eq!(message("windows-1252", b"\x93quoted\x94\n"), "\u{201c}quoted\u{201d}");
    // An unknown label is still readable as Latin-1.
    assert_eq!(message("no-such-encoding", b"caf\xe9\n"), "café");
    // Labels that would decode to nothing but U+FFFD (or can't be byte-oriented) read as Latin-1.
    assert_eq!(message("iso-2022-kr", b"caf\xe9\n"), "café");
    assert_eq!(message("utf-16le", b"caf\xe9\n"), "café");
    // The author's name is in the commit's encoding too.
    let raw = b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor \x93\xfa\x96\x7b <a@x> 1 +0000\ncommitter A <a@x> 1 +0000\nencoding Shift_JIS\n\nm\n";
    assert_eq!(parse_commit(raw).unwrap().author.name, "日本");
}

#[test]
fn invalid_utf8_without_header_falls_back_to_latin1() {
    let c = parse_commit(&raw("", b"na\xefve\n")).unwrap();
    assert_eq!(c.summary, "naïve");
}

#[test]
fn root_commit_has_no_parents_and_empty_message_is_ok() {
    let raw = b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A <a@x> 1 +0000\ncommitter A <a@x> 1 +0000\n\n";
    let c = parse_commit(raw).unwrap();
    assert!(c.parents.is_empty());
    assert_eq!(c.summary, "");
}

#[test]
fn crlf_message_preserves_body_without_carriage_returns() {
    let c = parse_commit(&raw("", b"Fix bug\r\n\r\nDetails here\r\n")).unwrap();
    assert_eq!(c.summary, "Fix bug");
    assert_eq!(c.body, "Details here");
    assert!(!c.summary.contains('\r'));
    assert!(!c.body.contains('\r'));
}

#[test]
fn message_without_blank_line_is_summary_only() {
    let c = parse_commit(&raw("", b"Just a title, no body\n")).unwrap();
    assert_eq!(c.summary, "Just a title, no body");
    assert_eq!(c.body, "");
}

#[test]
fn mergetag_multiline_header_is_skipped() {
    let mergetag = "mergetag object 3333333333333333333333333333333333333333\n type commit\n tag v1.0\n -----BEGIN PGP SIGNATURE-----\n abcdef\n -----END PGP SIGNATURE-----\n";
    let c = parse_commit(&raw(mergetag, b"Merge tag 'v1.0'\n\nMerge details\n")).unwrap();
    assert_eq!(c.parents.iter().map(|p| p.to_string()).collect::<Vec<_>>(), vec![P1, P2]);
    assert_eq!(c.summary, "Merge tag 'v1.0'");
    assert_eq!(c.body, "Merge details");
    assert!(!c.signed);
}

#[test]
fn signature_without_email_has_no_panic() {
    let raw = b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor Bob\ncommitter Bob\n\nMsg\n";
    let c = parse_commit(raw).unwrap();
    assert_eq!(c.author.name, "Bob");
    assert_eq!(c.author.email, "");
    assert_eq!(c.author.time, 0);
}

#[test]
fn keeps_the_full_message() {
    let c = parse_commit(&raw("", b"Title\nwrapped title line\n\nBody\r\n\r\nCo-authored-by: X <x@y>\n")).unwrap();
    assert_eq!(c.summary, "Title");
    assert_eq!(c.message, "Title\nwrapped title line\n\nBody\n\nCo-authored-by: X <x@y>");
}

#[test]
fn parse_oid_accepts_full_hex_only() {
    assert!(parse_oid(P1).is_ok());
    // SHA-256 repositories (64-hex ids) would need gix's `sha256` feature, which isn't enabled.
    for bad in ["HEAD", "1111111", "--output=/tmp/x", "", &"g".repeat(40), &"ab".repeat(32)] {
        assert_eq!(parse_oid(bad).unwrap_err().kind, crate::error::GbErrorKind::InvalidInput, "{bad}");
    }
}

mod read {
    use super::super::*;
    use crate::testing::{TestRepo, fixtures};

    fn open(r: &TestRepo) -> gix::Repository {
        gix::open(r.path()).unwrap()
    }

    #[test]
    fn reads_summary_and_full_body() {
        let r = TestRepo::new();
        fixtures::long_labels(&r);
        let id = r.git(&["rev-list", "--max-parents=0", "HEAD"]);
        let m = read_commit_message(&open(&r), &id).unwrap();
        assert_eq!(
            m,
            CommitMessage {
                id: id.clone(),
                summary: "Initial commit".into(),
                body: "With a body line\n\nA second paragraph,\nwrapped over two lines.".into()
            }
        );
    }

    #[test]
    fn a_multi_line_first_paragraph_keeps_its_other_lines_in_the_body() {
        let r = TestRepo::new();
        let id = r.commit("Line one\nline two\n\nThe body");
        let m = read_commit_message(&open(&r), &id).unwrap();
        assert_eq!(m.summary, "Line one");
        assert_eq!(m.body, "line two\n\nThe body");
        let id = r.commit("Summary only");
        assert_eq!(read_commit_message(&open(&r), &id).unwrap().body, "");
    }

    #[test]
    fn bad_ids_are_rejected() {
        let r = TestRepo::new();
        r.commit("Initial commit");
        let repo = open(&r);
        assert_eq!(read_commit_message(&repo, "not-hex").unwrap_err().kind, GbErrorKind::InvalidInput);
        assert_eq!(read_commit_message(&repo, &"1".repeat(40)).unwrap_err().kind, GbErrorKind::NotFound);
        let tree = r.git(&["rev-parse", "HEAD^{tree}"]);
        assert_eq!(read_commit_message(&repo, &tree).unwrap_err().kind, GbErrorKind::InvalidInput);
    }
}

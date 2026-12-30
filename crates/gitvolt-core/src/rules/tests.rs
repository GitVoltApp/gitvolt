use super::*;
use crate::testing::{TestRepo, isolated_git_env};
use std::collections::BTreeMap;

fn rules_of(repo: &gix::Repository) -> Option<Rules> {
    Rules::of(repo, &repo.index_or_empty().unwrap())
}

/// `git add` of every file into an index of its own: each one's mode and blob.
fn added(r: &TestRepo) -> BTreeMap<String, (String, String)> {
    let index = r.root().join("added-index");
    std::fs::copy(r.path().join(".git/index"), &index).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(r.path())
            .args(args)
            .envs(isolated_git_env())
            .env("GIT_INDEX_FILE", &index)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["add", "-A", "-f", "."]);
    let listed = git(&["ls-files", "-s", "-z"]);
    let entry = |l: &str| {
        let (meta, path) = l.split_once('\t')?;
        let mut f = meta.split(' ');
        Some((path.to_string(), (f.next()?.to_string(), f.next()?.to_string())))
    };
    listed.split('\0').filter_map(entry).collect()
}

/// Every file as `Rules::file` reads it is the blob and mode `git add` stores; what it leaves to git is what a
/// conversion, a link or a name could change.
#[test]
fn a_file_read_here_is_what_git_add_stores() {
    for r in TestRepo::both() {
        let attributes = "*.auto text=auto\n*.raw -text\n*.txt text\n*.crlf text eol=crlf\n*.old crlf\n*.flt filter=up\n\
                          *.off -filter -ident\n*.id ident\n*.enc working-tree-encoding=UTF-16LE-BOM\n*.b binary\n\
                          [attr]mine filter=up\n*.macro mine\n";
        r.write(".gitattributes", attributes);
        r.write("in/.gitattributes", "*.off filter=up\n*.flt !filter\n");
        r.git(&["config", "filter.up.clean", "sed s/shown/STORED/"]);
        r.git(&["config", "core.autocrlf", "false"]);
        let kinds = ["x", "x.auto", "x.raw", "x.txt", "x.crlf", "x.old", "x.off", "x.b"];
        let converted = ["x.flt", "x.id", "x.macro", "in/x.off"];
        let contents: [&[u8]; 9] = [
            b"",
            b"shown $Id$\n",
            b"shown\r\nlines\r\n",
            b"a CR\ralone\r\n",
            b"mixed\nlines\r\n",
            b"ends in one\r",
            b"\0binary\r\n",
            b"\x01\x02\x03 odd\r\n",
            "caf\u{e9}\r\n".as_bytes(),
        ];
        let mut paths = Vec::new();
        for (n, c) in contents.iter().enumerate() {
            // The filters' (a process each) on one content only.
            let filtered = converted.iter().chain(&["in/x.flt"]).filter(|_| n == 1);
            for k in kinds.iter().chain(filtered) {
                // New, or over an entry with LFs or CRLFs.
                for (was, old) in [("new", None), ("lf", Some("one\ntwo\n")), ("cr", Some("one\r\ntwo\r\n"))] {
                    let path = match k.strip_prefix("in/") {
                        Some(k) => format!("in/{was}{n}{k}"),
                        None => format!("d/{was}{n}{k}"),
                    };
                    if let Some(old) = old {
                        r.write(&path, old);
                    }
                    paths.push((path, c));
                }
            }
        }
        r.git(&["-c", "filter.up.clean=cat", "add", "-A", "."]);
        r.git(&["commit", "-q", "-m", "one"]);
        for (path, c) in &paths {
            r.write_bytes(path, c);
        }
        for config in ["false", "true", "input"] {
            r.git(&["config", "core.autocrlf", config]);
            let gits = added(&r);
            let repo = gix::open(r.path()).unwrap();
            let index = repo.index_or_empty().unwrap();
            let mut rules = rules_of(&repo).unwrap();
            let mut here = 0;
            for (path, _) in &paths {
                let entry = index.entry_by_path(path.as_bytes().as_bstr()).map(|e| (EntryKind::Blob, e.id));
                let Some((kind, bytes)) = rules.file(&repo, path, entry) else { continue };
                let id = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &bytes).unwrap();
                let ours = (kind.as_octal_str().to_string(), id.to_string());
                assert_eq!(ours, gits[path], "{path}, autocrlf={config}");
                let (inside, name) = (path.starts_with("in/"), path.split('x').next_back().unwrap());
                let left = if inside { name == ".off" } else { matches!(name, ".flt" | ".id" | ".macro") };
                assert!(!left, "{path} is converted");
                here += 1;
            }
            assert!(here > paths.len() / 3, "{here} of {}", paths.len());
        }
        r.git(&["config", "core.safecrlf", "true"]);
        let repo = gix::open(r.path()).unwrap();
        let mut rules = rules_of(&repo).unwrap();
        assert!(rules.file(&repo, "d/new2x", None).is_none(), "git may refuse it");
        r.git(&["config", "core.autocrlf", "nonsense"]);
        assert!(rules_of(&gix::open(r.path()).unwrap()).is_none(), "git dies of it");
    }
}

#[test]
fn a_file_that_isnt_plain_is_left_to_git() {
    let r = TestRepo::new();
    for f in ["a", "d/a", "nested/a", ".gitkeep", "d/.gitignore"] {
        r.write(f, "a\n");
    }
    r.git_in(&r.path().join("nested"), &["init", "-q"]);
    let repo = gix::open(r.path()).unwrap();
    let mut rules = rules_of(&repo).unwrap();
    let blob = |kind| Some((kind, r.hash().null()));
    let mut read = |path: &str, entry| rules.file(&repo, path, entry).map(|(kind, _)| kind);
    for f in ["a", "d/a", ".gitkeep", "d/.gitignore"] {
        assert_eq!(read(f, None), Some(EntryKind::Blob), "{f}");
    }
    for f in [
        "",
        "d",
        "d/",
        "none",
        "nested/a",
        "./a",
        "d/../a",
        ".git/config",
        ".GIT/config",
        "git~1/config",
        "d\\a",
        "a:b",
    ] {
        assert_eq!(read(f, None), None, "{f}");
    }
    for kind in [EntryKind::Link, EntryKind::Commit, EntryKind::Tree] {
        assert_eq!(read("a", blob(kind)), None, "{kind:?}");
    }
    r.git(&["config", "core.fileMode", "false"]);
    let repo = gix::open(r.path()).unwrap();
    let mut rules = rules_of(&repo).unwrap();
    let was = rules.file(&repo, "a", blob(EntryKind::BlobExecutable)).unwrap().0;
    assert_eq!(was, EntryKind::BlobExecutable, "the index's own mode");
    #[cfg(unix)]
    {
        r.git(&["config", "core.fileMode", "true"]);
        std::os::unix::fs::symlink("d", r.path().join("l")).unwrap();
        crate::platform::fs::set_mode(r.path().join("a"), 0o711).unwrap();
        let repo = gix::open(r.path()).unwrap();
        let mut rules = rules_of(&repo).unwrap();
        assert!(rules.file(&repo, "l", None).is_none() && rules.file(&repo, "l/a", None).is_none());
        assert_eq!(rules.file(&repo, "a", blob(EntryKind::Blob)).unwrap().0, EntryKind::BlobExecutable);
    }
    for (path, so) in [("d/a", true), ("d/A", false), ("D/a", false), ("d/none", false), ("none/a", false)] {
        assert_eq!(rules.spelled(&repo, path), so, "{path}");
    }
    let twice = |paths: &[&str]| spelled_twice(&paths.iter().map(|p| p.to_string()).collect::<Vec<_>>());
    assert!(twice(&["a", "A"]) && twice(&["d/a", "D/b"]) && !twice(&["d/a", "d/b", "a"]));
}

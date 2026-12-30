use super::*;
use crate::testing::write::identity;
use crate::testing::{TestRepo, isolated_git_env};

fn cli(more: &[(&str, &str)]) -> GitCli {
    let env = isolated_git_env().into_iter().chain(more.iter().map(|(k, v)| (k.into(), v.into()))).collect();
    GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(100))).with_env(env)
}

async fn made(at: &Path) -> Made {
    Made::open(&cli(&[]), &WriteToken::for_tests(), at).await.unwrap()
}

fn loose(r: &TestRepo) -> usize {
    r.git(&["count-objects"]).split(' ').next().unwrap().parse().unwrap()
}

/// What's stored here is what git reads, in the main worktree and a linked one; an object that's there isn't stored
/// again, here or in a repository this one borrows from, but is as good as new to `git prune`.
#[tokio::test]
async fn an_object_stored_here_is_gits() {
    for r in TestRepo::both() {
        identity(&r);
        r.commit("one");
        r.git(&["branch", "side"]);
        let linked = r.add_worktree("linked", "side");
        for (n, at) in [r.path(), linked.as_path()].into_iter().enumerate() {
            let mut m = made(at).await;
            assert!(m.here());
            let blob = m.put(Kind::Blob, format!("content {n}\r\n").as_bytes()).unwrap();
            let mut tree = gix::objs::Tree::empty();
            let entry =
                |name: &str| gix::objs::tree::Entry { mode: EntryKind::Blob.into(), filename: name.into(), oid: blob };
            tree.entries.extend([entry("a"), entry("b")]);
            let tree = m.put(Kind::Tree, &tree_bytes(&tree).unwrap()).unwrap();
            assert!(m.repo.has_object(tree), "read before it's stored");
            r.try_git(&["cat-file", "-e", &tree.to_string()]).unwrap_err();
            let before = loose(&r);
            m.store().unwrap();
            assert_eq!(loose(&r), before + 2);
            let id = r.git(&["rev-parse", &format!("{tree}:b")]);
            assert_eq!(id, blob.to_string());
            r.git(&["cat-file", "-e", &format!("{tree}^{{tree}}")]);
            // Again: nothing to store, and its file is young again.
            let file = loose_path(&m.repo, &blob);
            let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(1_000_000);
            crate::platform::fs::set_modified(&file, long_ago).unwrap();
            assert_eq!(m.put(Kind::Blob, format!("content {n}\r\n").as_bytes()).unwrap(), blob);
            assert_ne!(std::fs::metadata(&file).unwrap().modified().unwrap(), long_ago);
            m.store().unwrap();
            assert_eq!(loose(&r), before + 2);
        }
        r.git(&["fsck", "--strict", "--no-dangling"]);
        let objects = r.path().join(".git/objects");
        assert!(
            !std::fs::read_dir(&objects).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("tmp"))
        );
        #[cfg(unix)]
        {
            let theirs = r.git(&["rev-parse", "HEAD"]);
            let mode = |id: &str| {
                let m = std::fs::metadata(objects.join(&id[..2]).join(&id[2..])).unwrap();
                crate::platform::fs::mode(&m)
            };
            let ours = made(r.path()).await.put(Kind::Blob, b"content 0\r\n").unwrap().to_string();
            assert_eq!(mode(&ours), mode(&theirs), "as git leaves them");
        }
        // Borrowed from.
        let other = r.root().join("borrower");
        r.git(&["clone", "-q", "--shared", &r.path().display().to_string(), &other.display().to_string()]);
        let mut m = made(&other).await;
        m.put(Kind::Blob, b"content 0\r\n").unwrap();
        m.store().unwrap();
        assert!(r.git_in(&other, &["count-objects"]).starts_with("0 "));
    }
}

/// Where git would store an object another way, or can't be followed, it stores it.
#[tokio::test]
async fn git_stores_objects_where_its_settings_say_how() {
    let r = TestRepo::sha1();
    r.commit("one");
    assert!(made(r.path()).await.here());
    for (key, v, here) in [
        ("core.sharedRepository", "group", false),
        ("core.sharedRepository", "0660", false),
        ("core.sharedRepository", "false", true),
        ("core.autocrlf", "nonsense", false),
    ] {
        r.git(&["config", key, v]);
        assert_eq!(made(r.path()).await.here(), here, "{key}={v}");
        r.git(&["config", "--unset", key]);
    }
    for var in ["GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NEW_SETTING"] {
        let m = Made::open(&cli(&[(var, "x")]), &WriteToken::for_tests(), r.path()).await.unwrap();
        assert!(!m.here(), "{var}");
    }
}

/// `core.fsync` as git reads it: an object is flushed wherever git flushes it.
#[test]
fn an_object_is_flushed_where_git_flushes_it() {
    let r = TestRepo::new();
    let on = |key: &str, v: &str| {
        // Over the tests' own `core.fsync=none`.
        let repo =
            gix::open_opts(r.path(), gix::open::Options::isolated().config_overrides([format!("{key}={v}")])).unwrap();
        flushed(&repo).unwrap()
    };
    let default = cfg!(windows);
    assert_eq!(on("core.x", "y"), default);
    for (v, want) in [
        ("none", false),
        ("all", true),
        ("objects", true),
        ("committed", true),
        ("loose-object,index", true),
        ("none,loose-object", true),
        ("index", default),
        ("-loose-object", false),
        ("pack", default),
    ] {
        assert_eq!(on("core.fsync", v), want, "{v}");
    }
    assert!(on("core.fsyncObjectFiles", "true"));
}

/// Nothing half stored: a folder that can't be written is an error, with no object and no leftover.
#[cfg(unix)]
#[tokio::test]
async fn a_store_that_fails_leaves_nothing() {
    if crate::platform::fs::is_root() {
        return;
    }
    let r = TestRepo::new();
    r.commit("one");
    let objects = r.path().join(".git/objects");
    let mut m = made(r.path()).await;
    let id = m.put(Kind::Blob, b"content").unwrap();
    crate::platform::fs::set_mode(&objects, 0o500).unwrap();
    let e = m.store().unwrap_err();
    crate::platform::fs::set_mode(&objects, 0o700).unwrap();
    assert!(e.message.starts_with("storing git objects: "), "{e:?}");
    r.try_git(&["cat-file", "-e", &id.to_string()]).unwrap_err();
}

/// Commits made here against `git commit-tree`'s, and the dates it's given.
#[test]
fn commits_made_here_are_what_commit_tree_makes() {
    for r in TestRepo::both() {
        identity(&r);
        let one = r.commit("one");
        let two = r.commit("two");
        let tree = r.git(&["rev-parse", "HEAD^{tree}"]);
        let repo = gix::open(r.path()).unwrap();
        for (author, committer) in
            [("@1767300000 +0200", "@1767300060 -0330"), ("@1767300000 +0000", "@1767300000 +1245")]
        {
            for message in
                ["gitvolt snapshot: x", "a\n", "a\n\n", " two\n\nlines \u{4f60}\u{1f600}", "#x \"q\" \\ '", "\u{fffd}"]
            {
                for parents in [&[][..], &[&one], &[&one, &two]] {
                    let mut args = vec!["commit-tree", "--no-gpg-sign", &tree];
                    parents.iter().for_each(|p| args.extend(["-p", p.as_str()]));
                    args.extend(["-m", message]);
                    let out = std::process::Command::new("git")
                        .current_dir(r.path())
                        .args(&args)
                        .envs(isolated_git_env())
                        .envs([("GIT_AUTHOR_NAME", "GitVolt"), ("GIT_AUTHOR_EMAIL", "gitvolt@localhost")])
                        .envs([("GIT_COMMITTER_NAME", "GitVolt"), ("GIT_COMMITTER_EMAIL", "gitvolt@localhost")])
                        .envs([("GIT_AUTHOR_DATE", author), ("GIT_COMMITTER_DATE", committer)])
                        .output()
                        .unwrap();
                    let gits = String::from_utf8(out.stdout).unwrap().trim().to_string();
                    let parents: Vec<&str> = parents.iter().map(|p| p.as_str()).collect();
                    let [a, c] = [author, committer].map(|d| date(Some(d.into())).unwrap());
                    let ours =
                        commit(&repo, &tree, &parents, ("GitVolt <gitvolt@localhost>", &a, &c), message).unwrap();
                    let ours = gix::objs::compute_hash(r.hash(), Kind::Commit, &ours).unwrap().to_string();
                    assert_eq!(ours, gits, "{message:?} {author}");
                }
            }
        }
        let who = ("GitVolt <gitvolt@localhost>", "1 +0000", "1 +0000");
        for odd in ["", "a\0b", "\u{ffff}", "\u{1fffe}", "\u{fdd0}"] {
            assert_eq!(commit(&repo, &tree, &[], who, odd), None, "{odd:?}");
        }
        r.git(&["config", "i18n.commitEncoding", "ISO-8859-1"]);
        assert_eq!(commit(&gix::open(r.path()).unwrap(), &tree, &[], who, "a"), None, "another encoding");
        for d in [
            "yesterday",
            "@1767300000",
            "@1767300000 +200",
            "@1767300000 UTC",
            "@17673000000 +0200",
            "1767300000 +0200",
        ] {
            assert_eq!(date(Some(d.into())), None, "{d}");
        }
        // Now, as git's own clock and zone have it.
        let out = std::process::Command::new("git")
            .args(["var", "GIT_AUTHOR_IDENT"])
            .envs(isolated_git_env())
            .env_remove("GIT_AUTHOR_DATE")
            .output()
            .unwrap();
        let (ours, theirs) = (date(None).unwrap(), String::from_utf8(out.stdout).unwrap().trim().to_string());
        let zone = |s: &str| s.rsplit(' ').next().unwrap().to_string();
        assert_eq!(zone(&ours), zone(&theirs));
        let seconds: i64 = ours.split(' ').next().unwrap().parse().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        assert!((now - seconds).abs() < 60);
    }
}

/// The index's tree against `git write-tree`'s, as files come and go in it.
#[tokio::test]
async fn the_tree_of_an_index_is_what_write_tree_writes() {
    for (format, kind) in [(0, "plain"), (1, "plain"), (0, "split"), (0, "v4")] {
        let r = TestRepo::both().into_iter().nth(format).unwrap();
        identity(&r);
        for f in ["a", "d/a", "d/e/f", "d-x", "d.x", "d0", "x/y/z/w", "x/y/v", "caf\u{e9}/\u{4f60}"] {
            r.write(f, f);
        }
        r.git(&["add", "."]);
        match kind {
            "split" => drop(r.git(&["update-index", "--split-index"])),
            "v4" => drop(r.git(&["update-index", "--index-version", "4"])),
            _ => {}
        }
        let same = async |what: &str| {
            let mut m = made(r.path()).await;
            let index = m.repo.index_or_empty().unwrap();
            let ours = index_tree(&m, &index).unwrap().map(|id| id.to_string());
            // Stored whole: git reads all of it before it writes its own.
            m.store().unwrap();
            if let Some(id) = &ours {
                r.git(&["ls-tree", "-r", "-t", id]);
                let index = r.root().join("read-back");
                let _ = std::fs::remove_file(&index);
                let out = std::process::Command::new("git")
                    .current_dir(r.path())
                    .args(["read-tree", id])
                    .envs(isolated_git_env())
                    .env("GIT_INDEX_FILE", &index)
                    .status()
                    .unwrap();
                assert!(out.success(), "{kind}, {what}: git reads it back");
            }
            assert_eq!(ours.as_ref(), r.try_git(&["write-tree"]).ok().as_ref(), "{kind}, {what}");
        };
        same("nothing committed").await;
        r.git(&["commit", "-q", "-m", "one"]);
        same("committed").await;
        type Step<'a> = (&'a str, &'a dyn Fn());
        let steps: &[Step] = &[
            ("a file changed deep down", &|| {
                r.write("x/y/z/w", "2");
                r.git(&["add", "x"]);
            }),
            ("another, the trees above it stale", &|| {
                r.write("d/a", "2");
                r.git(&["add", "d/a"]);
            }),
            ("a new folder", &|| {
                r.write("new/n", "n");
                r.write("d/new/n", "n");
                r.git(&["add", "new", "d/new"]);
            }),
            ("a folder gone", &|| drop(r.git(&["rm", "-q", "-r", "--cached", "x/y/z"]))),
            ("an intent to add", &|| {
                r.write("ita/only", "i");
                r.write("d/ita", "i");
                r.git(&["add", "-N", "ita/only", "d/ita"]);
            }),
            ("a mode, a link and a submodule", &|| {
                let blob = r.git(&["rev-parse", "HEAD:a"]);
                r.git(&["update-index", "--chmod=+x", "a"]);
                r.git(&["update-index", "--add", "--cacheinfo", &format!("120000,{blob},l")]);
                let commit = r.made_up_oid('7');
                r.git(&["update-index", "--add", "--cacheinfo", &format!("160000,{commit},d/sub")]);
            }),
            ("a folder in a file's place", &|| {
                r.git(&["rm", "-q", "--cached", "d0"]);
                std::fs::remove_file(r.path().join("d0")).unwrap();
                r.write("d0/in", "in");
                r.git(&["add", "d0/in"]);
            }),
            ("an object that isn't there", &|| {
                let gone = r.made_up_oid('7');
                r.git(&["update-index", "--add", "--info-only", "--cacheinfo", &format!("100644,{gone},d/gone")]);
            }),
            ("nothing at all", &|| drop(r.git(&["read-tree", "--empty"]))),
        ];
        for (what, step) in steps {
            step();
            same(what).await;
        }
    }
}

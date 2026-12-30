//! What the stash operations read in this process is what git says, on repositories made to be awkward.

use super::*;
use crate::git::GitCli;
use crate::testing::isolated_git_env;
use crate::write::stash::merge::{Change, Pair, index_records};
use crate::write::stash::objects::{self, commit_like, new_trees};
use crate::write::stash::seen::Seen;
use crate::write::stash::{
    Bytes,
    apply::{index_differs, staged_names},
    at, listed, stash_list,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};

fn cli() -> GitCli {
    GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(10))).with_env(isolated_git_env())
}

/// `git <args>` with `stdin`: its output, as bytes.
fn git(r: &TestRepo, args: &[&str], envs: &[(&str, &std::ffi::OsStr)], stdin: &[u8]) -> Vec<u8> {
    let mut child = std::process::Command::new("git")
        .current_dir(r.path())
        .args(args)
        .envs(isolated_git_env())
        .envs(envs.iter().copied())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), stdin).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}");
    out.stdout
}

fn text(out: Vec<u8>) -> String {
    String::from_utf8(out).unwrap().trim().to_string()
}

/// A raw diff's files (`diff-tree -r -z`, `diff-index -z`).
fn raw(out: &[u8]) -> Vec<Pair> {
    let fields: Vec<&[u8]> = out.split(|b| *b == 0).filter(|f| !f.is_empty()).collect();
    fields
        .chunks(2)
        .map(|c| {
            let meta = String::from_utf8(c[0].to_vec()).unwrap();
            let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let side = |mode: &str, id: &str| (mode != "000000").then(|| (mode.to_string(), id.to_string()));
            (c[1].to_vec(), side(f[0], f[2]), side(f[1], f[3]))
        })
        .collect()
}

/// The tree of `files` (path, content), written by git.
fn tree(r: &TestRepo, files: &[(&[u8], &str, &str)]) -> String {
    let index = r.root().join("tree-index");
    let _ = std::fs::remove_file(&index);
    let mut info = Vec::new();
    for (path, mode, content) in files {
        let id = match *mode {
            "160000" => r.made_up_oid(content.chars().next().unwrap()),
            _ => text(git(r, &["hash-object", "-w", "--stdin"], &[], content.as_bytes())),
        };
        info.extend_from_slice(format!("{mode} {id}\t").as_bytes());
        info.extend_from_slice(path);
        info.push(0);
    }
    let envs = [("GIT_INDEX_FILE", index.as_os_str())];
    git(r, &["update-index", "--add", "--replace", "-z", "--index-info"], &envs, &info);
    text(git(r, &["write-tree"], &envs, b""))
}

/// Trees with every kind of change between them: a file for a folder and back, a folder emptied, modes, links,
/// submodules, and names that sort around `/` or aren't UTF-8.
fn trees(r: &TestRepo) -> Vec<String> {
    let common: &[(&[u8], &str, &str)] = &[
        (b"d/e/f", "100644", "f"),
        (b"d-x", "100644", "dash"),
        (b"d.x", "100644", "dot"),
        (b"d0", "100644", "nought"),
        (b"caf\xe9/\xff\xfe", "100644", "latin"),
        (b"new\nline\ttab \"q\"", "100644", "odd"),
    ];
    let with = |more: &[(&[u8], &str, &str)]| tree(r, &[common, more].concat());
    vec![
        with(&[]),
        with(&[(b"d/a", "100644", "a"), (b"x", "100644", "x"), (b"l", "120000", "x"), (b"s", "160000", "1")]),
        with(&[(b"d/a", "100755", "a"), (b"x/y/z", "100644", "z"), (b"l", "100644", "x"), (b"s", "160000", "2")]),
        with(&[(b"d/a/b", "100644", "b"), (b"x", "120000", "x"), (b"s/in", "100644", "in"), (b"l", "160000", "1")]),
        tree(r, &[(b"d", "100644", "a file"), (b"caf\xe9/\xff\xfe", "100755", "latin")]),
        tree(r, &[]),
    ]
}

/// Tree diffs, listings, and the trees made here, against `diff-tree`, `ls-tree`, and a temp index's `write-tree`.
#[test]
fn trees_read_and_made_here_are_gits() {
    for r in TestRepo::both() {
        let all = trees(&r);
        let repo = gix::open(r.path()).unwrap();
        for a in &all {
            assert_eq!(objects::tree_of(&repo, a).unwrap(), *a);
            let listed: BTreeMap<Bytes, (String, String)> = git(&r, &["ls-tree", "-r", "-z", a], &[], b"")
                .split(|b| *b == 0)
                .filter(|l| !l.is_empty())
                .map(|l| {
                    let tab = l.iter().position(|b| *b == b'\t').unwrap();
                    let meta = String::from_utf8(l[..tab].to_vec()).unwrap();
                    let f: Vec<&str> = meta.split(' ').collect();
                    (l[tab + 1..].to_vec(), (f[0].to_string(), f[2].to_string()))
                })
                .collect();
            assert_eq!(objects::files(&repo, a).unwrap(), listed);
            for b in &all {
                let git_says = raw(&git(&r, &["diff-tree", "-r", "-z", "--no-renames", a, b], &[], b""));
                let pairs = objects::pairs(&repo, a, b).unwrap();
                assert_eq!(pairs, git_says, "{a}..{b}");
                // Every subset of a few of the changes on `a`, as a narrowed stash's tree is made.
                for skip in 0..3 {
                    let some: Vec<Change> =
                        pairs.iter().skip(skip).step_by(skip + 1).map(|(p, _, new)| (p.clone(), new.clone())).collect();
                    let index = r.root().join("made-index");
                    let _ = std::fs::remove_file(&index);
                    let envs = [("GIT_INDEX_FILE", index.as_os_str())];
                    let mut info = Vec::new();
                    for (p, e) in &some {
                        let (mode, id) = e.clone().unwrap_or_else(|| ("0".into(), "0".repeat(a.len())));
                        info.extend_from_slice(format!("{mode} {id}\t").as_bytes());
                        info.extend_from_slice(p);
                        info.push(0);
                    }
                    git(&r, &["read-tree", a], &envs, b"");
                    git(&r, &["update-index", "--replace", "-z", "--index-info"], &envs, &info);
                    let want = text(git(&r, &["write-tree"], &envs, b""));
                    let new = new_trees(&repo, &[(a, some.iter().collect())]).unwrap();
                    assert_eq!(new.ids, [want.as_str()], "{a} with {some:?}");
                    let printed = text(git(&r, &["mktree", "--batch", "-z"], &[], &new.input().unwrap()));
                    let stored: Vec<String> = new.trees.iter().map(|(id, _)| id.to_string()).collect();
                    assert_eq!(printed.lines().collect::<Vec<_>>(), stored, "what git stores");
                }
            }
        }
    }
}

/// A commit made like another one, against `git commit-tree` given what `git show` says of it.
#[test]
fn commits_made_here_are_gits() {
    for r in TestRepo::both() {
        identity(&r);
        let base = r.commit("base");
        let tree = r.git(&["rev-parse", "HEAD^{tree}"]);
        let commit = |message: &str, name: &str, date: &str, config: &[&str]| {
            let args = [config, &["commit-tree", &tree, "-p", &base, "-F", "-"]].concat();
            let envs = [
                ("GIT_AUTHOR_NAME", name.as_ref()),
                ("GIT_COMMITTER_NAME", "Grace \u{e9}".as_ref()),
                ("GIT_AUTHOR_DATE", date.as_ref()),
                ("GIT_COMMITTER_DATE", "@1767225600 -0330".as_ref()),
            ];
            text(git(&r, &args, &envs, message.as_bytes()))
        };
        let latin: &[&str] = &["-c", "i18n.commitEncoding=ISO-8859-1"];
        let repo = gix::open(r.path()).unwrap();
        for (message, name, date, config) in [
            ("On main: x", "Ada Lovelace", "@1767225600 +0000", &[][..]),
            ("On main: x\n\nmore\n\n\n", "Ada", "@1767225601 +1245", &[]),
            ("\n\n  indented, \u{4f60}\n", "\u{4f60}\u{597d}", "@1767225601 -0100", &[]),
            ("index on main: 1234567 one\n", "Ada", "@1767225600 +0000", latin),
        ] {
            let of = commit(message, name, date, config);
            let show = |format: &str| {
                let args = [config, &["show", "-s", "--date=raw", format, &of]].concat();
                git(&r, &args, &[], b"")
            };
            let who = String::from_utf8(show("--format=%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd")).unwrap();
            let who: Vec<&str> = who.trim_end().split('\0').collect();
            let names = ["AUTHOR_NAME", "AUTHOR_EMAIL", "AUTHOR_DATE", "COMMITTER_NAME", "COMMITTER_EMAIL"];
            let names: Vec<String> = names.iter().chain(&["COMMITTER_DATE"]).map(|n| format!("GIT_{n}")).collect();
            let envs: Vec<_> = names.iter().map(String::as_str).zip(who.iter().map(std::ffi::OsStr::new)).collect();
            let args = [config, &["commit-tree", "--no-gpg-sign", &tree, "-F", "-", "-p", &of, "-p", &base]].concat();
            let want = text(git(&r, &args, &envs, &show("--format=%B")));
            let made = commit_like(&repo, &of, &tree, &[&of, &base]).unwrap();
            assert_eq!(made.id, want, "{message:?}");
            assert_eq!(text(git(&r, &["hash-object", "-t", "commit", "-w", "--stdin"], &[], &made.data)), want);
            assert_eq!(objects::parents(&repo, &want).unwrap(), [of.as_str(), &base]);
            assert_eq!(objects::message(&repo, &of).unwrap().trim(), text(show("--format=%B")));
        }
    }
}

/// The stash list and `stash@{n}` read from the files, against `git stash list` and `git rev-parse`.
#[tokio::test]
async fn the_stash_list_is_gits() {
    for r in TestRepo::both() {
        identity(&r);
        let same = async |r: &TestRepo, what: &str| {
            let git_says: Vec<(String, String)> = r
                .git(&["stash", "list", "--format=%H%x00%gs"])
                .lines()
                .map(|l| l.split_once('\0').map(|(o, s)| (o.to_string(), s.to_string())).unwrap())
                .collect();
            assert_eq!(listed(r.path()), Some(git_says.clone()), "{what}");
            for n in 0..=git_says.len() {
                let now = r.try_git(&["rev-parse", "--verify", "-q", &format!("stash@{{{n}}}")]).ok();
                assert_eq!(at(&cli(), r.path(), n).await, now, "{what}: stash@{{{n}}}");
            }
        };
        same(&r, "no commit").await;
        r.commit("one");
        same(&r, "none").await;
        for n in ["a", "b  with   spaces\tand a tab", "c\n\nmany\nlines", "\u{e9}t\u{e9}: d"] {
            r.write("file_0.txt", n);
            r.git(&["stash", "push", "-q", "-m", n]);
            same(&r, n).await;
        }
        r.git(&["stash", "drop", "-q", "stash@{1}"]);
        same(&r, "one dropped").await;
        r.git(&["pack-refs", "--all"]);
        same(&r, "packed").await;
        let second = r.git(&["rev-parse", "stash@{1}"]);
        r.git(&["stash", "store", "-m", "again, twice listed", &second]);
        same(&r, "one listed twice").await;
        let linked = r.root().join("linked");
        r.git(&["worktree", "add", "-q", "--detach", &linked.display().to_string()]);
        assert_eq!(listed(&linked), listed(r.path()), "every worktree's");
        // Anything unclear is git's to answer.
        let log = r.path().join(".git/logs/refs/stash");
        let whole = std::fs::read_to_string(&log).unwrap();
        for broken in
            [format!("{whole}not an entry\n"), whole.lines().next().unwrap().to_string() + "\n", String::new()]
        {
            std::fs::write(&log, broken).unwrap();
            assert_eq!(listed(r.path()), None);
        }
        std::fs::remove_file(&log).unwrap();
        assert_eq!(listed(r.path()), None);
        std::fs::write(&log, &whole).unwrap();
        r.git(&["stash", "clear"]);
        same(&r, "cleared").await;
    }
    // reftable keeps neither file.
    let r = TestRepo::new();
    let dir = r.root().join("reftable");
    if r.try_git(&["init", "-q", "-b", "main", "--ref-format=reftable", &dir.display().to_string()]).is_ok() {
        for a in [&["commit", "-q", "--allow-empty", "-m", "one"][..], &["update-index", "--refresh"]] {
            r.git_in(&dir, a);
        }
        std::fs::write(dir.join("a"), "a").unwrap();
        r.git_in(&dir, &["stash", "push", "-q", "-u", "-m", "s"]);
        assert_eq!(listed(&dir), None);
        let git_says = r.git_in(&dir, &["rev-parse", "stash@{0}"]);
        assert_eq!(stash_list(&cli(), &dir).await.unwrap(), [(git_says.clone(), "On main: s".to_string())]);
        assert_eq!(at(&cli(), &dir, 0).await, Some(git_says));
    }
}

/// Every kind of staged and unstaged change, one of each.
fn awkward(format: usize) -> TestRepo {
    let r = TestRepo::both().into_iter().nth(format).unwrap();
    identity(&r);
    for f in ["m", "s", "u", "gone", "del", "back", "ren", "far", "mode", "f2d", "d2f/x", "d/a b", "d/\u{e9}", "d-e"] {
        r.write(f, &format!("{f}\n{TEN}"));
    }
    r.write(".gitignore", "*.log\n");
    r.write("sub/x", "x\n");
    let sub = r.path().join("sub");
    for a in [&["init", "-q", "-b", "main"][..], &["add", "x"], &["commit", "-q", "-m", "s1"]] {
        r.git_in(&sub, a);
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    let edit = |f: &str, from: &str, to: &str| {
        let t = std::fs::read_to_string(r.path().join(f)).unwrap();
        r.write(f, &t.replacen(from, to, 1));
    };
    for f in ["m", "s", "d/a b"] {
        edit(f, "\n1\n", "\none\n");
    }
    r.git(&["mv", "ren", "d/renamed"]);
    r.git(&["mv", "far", "near"]);
    edit("near", "\n1\n", "\none\n");
    r.git(&["rm", "-q", "gone"]);
    r.git(&["rm", "-q", "--cached", "back"]);
    r.git(&["rm", "-q", "f2d", "d2f/x"]);
    r.write("f2d/in", "in\n");
    r.write("d2f", "file\n");
    r.git(&["add", "m", "s", "d", "near", "f2d", "d2f"]);
    r.git(&["update-index", "--chmod=+x", "mode"]);
    r.write("ita", "ita\n");
    r.git(&["add", "-N", "ita"]);
    for f in ["m", "u", "d/\u{e9}", "d/renamed"] {
        edit(f, "8\n", "eight\n");
    }
    std::fs::remove_file(r.path().join("del")).unwrap();
    // Its stat alone changed.
    r.write("d-e", &format!("d-e\n{TEN}"));
    r.write("new", "new\n");
    r.write("d/deep/new", "new\n");
    r.write("d/a.log", "ignored\n");
    r.write("nested/x", "x\n");
    r.git_in(&r.path().join("nested"), &["init", "-q", "-b", "main"]);
    r.git_in(&sub, &["commit", "-q", "--allow-empty", "-m", "s2"]);
    r
}

/// The one status against the reads it stands for: `diff-index --cached`, its rename pairs, `diff-index`, `diff` and
/// `ls-files --others`.
#[tokio::test]
async fn the_status_says_what_five_reads_did() {
    for format in 0..2 {
        let r = awkward(format);
        let read = |args: &[&str]| git(&r, args, &[], b"");
        let names = |out: Vec<u8>| -> BTreeSet<Bytes> {
            out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(<[u8]>::to_vec).collect()
        };
        let token = crate::write::WriteToken::for_tests();
        let same_staged = async |what: &str| {
            let gits = names(read(&["diff-index", "--cached", "--name-only", "--no-renames", "-z", "HEAD"]));
            let log = std::sync::Arc::new(crate::log::CommandLog::new(10));
            let cli = GitCli::new(log.clone()).with_env(isolated_git_env());
            let ours = staged_names(&cli, &token, r.path()).await.unwrap();
            assert_eq!(ours.into_iter().collect::<BTreeSet<_>>(), gits, "{what}");
            log.entries().len()
        };
        assert_eq!(same_staged("an intent to add, a submodule").await, 1, "git's to say");
        for submodule_dirt in [false, true] {
            if submodule_dirt {
                r.git(&["add", "sub"]);
                r.write("sub/untracked", "u\n");
            }
            let seen = Seen::read(&cli(), r.path()).await.unwrap();
            // `diff-index` lists an intent to add as an empty file: it isn't in the stash's index part.
            let ita = |p: &Pair| p.0 != b"ita";
            let staged = raw(&read(&["diff-index", "--cached", "-r", "-z", "--no-renames", "HEAD"]));
            assert_eq!(seen.staged, staged.into_iter().filter(ita).collect::<Vec<_>>());
            assert_eq!(seen.staged.iter().any(|(p, ..)| p == b"sub"), submodule_dirt);
            let changed: Vec<_> = raw(&read(&["diff-index", "-r", "-z", "--no-renames", "HEAD"]))
                .into_iter()
                .filter(|(p, ..)| p != b"d-e")
                .map(|(p, head, _)| (p, head))
                .collect();
            assert_eq!(seen.changed, changed);
            let mut unstaged = names(read(&["diff", "--name-only", "-z", "--no-renames", "--no-ext-diff"]));
            unstaged.extend(names(read(&["ls-files", "-o", "--exclude-standard", "-z"])));
            assert_eq!(seen.unstaged, unstaged);
            let listed = names(read(&["diff-index", "--cached", "-M", "--name-status", "-z", "HEAD"]));
            assert!(listed.contains(&b"R100"[..]), "an exact rename: {listed:?}");
            let renames: HashSet<_> = seen.renames.iter().cloned().collect();
            let pair = |a: &str, b: &str| (a.as_bytes().to_vec(), b.as_bytes().to_vec());
            assert_eq!(renames, HashSet::from([pair("ren", "d/renamed"), pair("far", "near")]));
            assert!(!seen.unmerged);
            assert_eq!(seen.intended, [b"ita"]);
        }
        // Renames off in the config don't hide one, as `-M` doesn't mind it.
        r.git(&["config", "status.renames", "false"]);
        r.git(&["config", "diff.renames", "false"]);
        assert_eq!(Seen::read(&cli(), r.path()).await.unwrap().renames.len(), 2);
        r.git(&["rm", "-q", "-f", "--cached", "sub", "ita"]);
        assert_eq!(same_staged("a submodule taken out").await, 1);
        std::fs::remove_dir_all(r.path().join("sub")).unwrap();
        r.git(&["commit", "-q", "-m", "without it"]);
        assert_eq!(same_staged("nothing").await, 0);
        r.git(&["rm", "-q", "-r", "--cached", "d", "m"]);
        r.git(&["update-index", "--chmod=+x", "s"]);
        assert_eq!(same_staged("files gone, a mode").await, 0);
    }
    let r = repo();
    r.switch_new("side");
    r.write("a.txt", "side\n");
    r.git(&["commit", "-q", "-am", "side"]);
    r.switch("main");
    r.write("a.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    r.try_git(&["merge", "-q", "side"]).unwrap_err();
    let seen = Seen::read(&cli(), r.path()).await.unwrap();
    assert!(seen.unmerged && seen.tracked.contains("a.txt"));
}

/// The index's entries, which of them differ from two trees, and its own tree, against `ls-files -s`, `diff-index` and
/// `write-tree`: a plain index, a split one, a sparse one, and copies of them in another folder.
#[tokio::test]
async fn the_index_is_read_as_git_reads_it() {
    for (format, kind) in [(0, "plain"), (1, "plain"), (0, "split"), (0, "sparse"), (0, "v4")] {
        let r = awkward(format);
        let head = r.git(&["rev-parse", "HEAD^{tree}"]);
        match kind {
            "split" => drop(r.git(&["update-index", "--split-index"])),
            "v4" => drop(r.git(&["update-index", "--index-version", "4"])),
            "sparse" => {
                r.git(&["reset", "-q", "--hard"]);
                r.git(&["sparse-checkout", "set", "--cone", "--sparse-index", "d"]);
                r.write("d/a b", "staged\n");
                r.git(&["add", "d/a b"]);
            }
            _ => {}
        }
        let known = |r: &TestRepo| {
            let repo = gix::open(r.path()).unwrap();
            crate::journal::staging::known_tree(&repo).unwrap().map(|id| id.to_string())
        };
        assert_eq!(known(&r), None, "{kind}: staged since its trees were written");
        let copy = r.root().join("elsewhere").join("index");
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::copy(r.path().join(".git/index"), &copy).unwrap();
        let envs = [("GIT_INDEX_FILE", copy.as_os_str())];
        let git_says = String::from_utf8(git(&r, &["ls-files", "-s", "-z"], &envs, b"")).unwrap();
        let ours: String = index_records(&cli(), r.path(), &copy)
            .await
            .unwrap()
            .iter()
            .map(|e| format!("{} {} {}\t{}\0", e.entry.0, e.entry.1, e.stage, String::from_utf8_lossy(&e.path)))
            .collect();
        assert_eq!(ours, git_says, "{kind}");
        if kind != "sparse" {
            r.git(&["reset", "-q", "--", "ita"]);
        }
        let index = r.git(&["write-tree"]);
        if kind != "sparse" {
            assert_eq!(known(&r), Some(index.clone()), "{kind}: git left its tree in it");
        }
        let repo = gix::open(r.path()).unwrap();
        let part = objects::pairs(&repo, &head, &index).unwrap();
        assert!(!part.is_empty());
        r.git(&["add", "-N", if kind == "sparse" { "d/a b" } else { "ita" }]);
        r.git(&["reset", "-q", "HEAD", "--", "d/a b"]);
        let differs = index_differs(&cli(), r.path(), &part, &head, &index).await.unwrap();
        let names = |tree: &str| -> HashSet<Bytes> {
            git(&r, &["diff-index", "--cached", "--name-only", "--no-renames", "-z", tree], &[], b"")
                .split(|b| *b == 0)
                .filter(|p| part.iter().any(|f| f.0 == *p))
                .map(<[u8]>::to_vec)
                .collect()
        };
        assert_eq!((&differs.old, &differs.new), (&names(&head), &names(&index)), "{kind}");
        assert!(differs.new.contains(&b"d/a b"[..]), "{kind}: unstaged since");
    }
}

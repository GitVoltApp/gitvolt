use super::*;
use std::process::Command;
use std::time::Instant;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .envs(crate::orbital::people::git_env())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .trim_end()
        .to_string()
}

fn ilse(time: i64) -> Sig<'static> {
    Sig {
        name: "Ilse Varga",
        email: "ilse.varga@example.com",
        time,
        tz_minutes: 60,
    }
}

#[test]
fn a_small_history_imports_with_a_merge_a_tag_and_refs() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let mut h = History::new();
    let readme = h.blob(b"# Orbital\n");
    let script = h.blob(b"#!/bin/sh\necho hi\n");
    assert_eq!(h.blob(b"# Orbital\n"), readme, "blobs are deduplicated");
    let t = 1_728_300_000;
    let root = h.commit(
        &[],
        ilse(t),
        ilse(t),
        "Start Orbital",
        &[
            Change::Put {
                path: "README.md".into(),
                mode: 0o100644,
                blob: readme,
            },
            Change::Put {
                path: "tools/hi.sh".into(),
                mode: 0o100755,
                blob: script,
            },
        ],
    );
    let game = h.blob(b"fn main() {}\n");
    let side = h.commit(
        &[root],
        ilse(t + 60),
        ilse(t + 60),
        "Add the game",
        &[Change::Put {
            path: "src/main.rs".into(),
            mode: 0o100644,
            blob: game,
        }],
    );
    let readme2 = h.blob(b"# Orbital\n\nA game.\n");
    let main2 = h.commit(
        &[root],
        ilse(t + 120),
        ilse(t + 120),
        "Describe the game",
        &[
            Change::Put {
                path: "README.md".into(),
                mode: 0o100644,
                blob: readme2,
            },
            Change::Delete("tools/hi.sh".into()),
        ],
    );
    let merge = h.commit(
        &[main2, side],
        ilse(t + 180),
        ilse(t + 180),
        "Merge branch 'feature/game' into 'main'\n\nAdd the game\n\nSee merge request orbital/orbital!1",
        &[Change::Put { path: "src/main.rs".into(), mode: 0o100644, blob: game }],
    );
    h.tag("v0.1.0", merge, ilse(t + 240), "Orbital 0.1.0\n");
    h.reset("refs/heads/main", merge);
    h.reset("refs/heads/feature/game", side);
    assert_eq!(h.commits(), 4);
    let marks = dir.path().join("marks");
    fast_import(&dir.path().join(".git"), &h.finish(), Some(&marks)).unwrap();
    let d = dir.path();
    assert_eq!(
        git(d, &["log", "--format=%s", "main"])
            .lines()
            .collect::<Vec<_>>(),
        [
            "Merge branch 'feature/game' into 'main'",
            "Describe the game",
            "Add the game",
            "Start Orbital"
        ]
    );
    assert_eq!(
        git(d, &["rev-list", "--parents", "-n1", "main"])
            .split(' ')
            .count(),
        3
    );
    assert_eq!(
        git(d, &["ls-tree", "--name-only", "-r", "main"])
            .lines()
            .collect::<Vec<_>>(),
        ["README.md", "src/main.rs"]
    );
    assert!(
        git(d, &["ls-tree", &read_marks(&marks)[&root], "tools/hi.sh"]).starts_with("100755")
    );
    assert_eq!(git(d, &["cat-file", "-t", "v0.1.0"]), "tag");
    assert_eq!(
        git(
            d,
            &["log", "-1", "--format=%an <%ae> %ad", "--date=raw", "main"]
        ),
        format!("Ilse Varga <ilse.varga@example.com> {} +0100", t + 180)
    );
    assert_eq!(read_marks(&marks)[&merge], git(d, &["rev-parse", "main"]));
    assert_eq!(
        git(d, &["rev-parse", "feature/game"]),
        read_marks(&marks)[&side]
    );
    assert_eq!(
        git(d, &["for-each-ref", "--format=%(refname)", SCRATCH]),
        "",
        "the scratch ref is gone"
    );
}

#[test]
fn a_second_root_starts_its_own_tree() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let mut h = History::new();
    let a = h.blob(b"a\n");
    let b = h.blob(b"b\n");
    let put = |path: &str, blob| Change::Put {
        path: path.into(),
        mode: 0o100644,
        blob,
    };
    let one = h.commit(
        &[],
        ilse(1_728_300_000),
        ilse(1_728_300_000),
        "One",
        &[put("a", a)],
    );
    let other = h.commit(
        &[],
        ilse(1_728_300_060),
        ilse(1_728_300_060),
        "Other",
        &[put("b", b)],
    );
    h.reset("refs/heads/main", one);
    h.reset("refs/heads/pages", other);
    fast_import(&dir.path().join(".git"), &h.finish(), None).unwrap();
    assert_eq!(git(dir.path(), &["rev-list", "--count", "pages"]), "1");
    assert_eq!(git(dir.path(), &["ls-tree", "--name-only", "pages"]), "b");
}

#[test]
fn a_second_stream_continues_from_a_sha() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let mut h = History::new();
    let b = h.blob(b"one\n");
    let root = h.commit(
        &[],
        ilse(1_728_300_000),
        ilse(1_728_300_000),
        "One",
        &[Change::Put {
            path: "f".into(),
            mode: 0o100644,
            blob: b,
        }],
    );
    h.reset("refs/heads/main", root);
    fast_import(&dir.path().join(".git"), &h.finish(), None).unwrap();
    let sha = git(dir.path(), &["rev-parse", "main"]);
    let mut h2 = History::new();
    let b2 = h2.blob(b"two\n");
    let next = h2.commit_after(
        &sha,
        ilse(1_728_300_600),
        ilse(1_728_300_600),
        "Two",
        &[Change::Put {
            path: "f".into(),
            mode: 0o100644,
            blob: b2,
        }],
    );
    h2.reset("refs/demo/next", next);
    fast_import(&dir.path().join(".git"), &h2.finish(), None).unwrap();
    assert_eq!(
        git(dir.path(), &["rev-list", "--count", "main..refs/demo/next"]),
        "1"
    );
}

#[test]
fn a_bad_stream_reports_gits_error() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let err = fast_import(
        &dir.path().join(".git"),
        b"commit refs/heads/x\nnonsense\n",
        None,
    )
    .unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn timezones_format() {
    assert_eq!(
        (tz(60), tz(-480), tz(0), tz(330)),
        (
            "+0100".into(),
            "-0800".into(),
            "+0000".into(),
            "+0530".into()
        )
    );
}

#[test]
fn changes_render_paths_with_modes_and_deletes() {
    let mut h = History::new();
    let changes = h.changes(
        [
            "tools/ci.sh".to_string(),
            "README.md".into(),
            "gone.txt".into(),
        ],
        |p| (p != "gone.txt").then(|| Rc::from(p.as_bytes())),
    );
    assert_eq!(
        changes,
        [
            Change::Put {
                path: "tools/ci.sh".into(),
                mode: 0o100755,
                blob: 1
            },
            Change::Put {
                path: "README.md".into(),
                mode: 0o100644,
                blob: 2
            },
            Change::Delete("gone.txt".into()),
        ]
    );
    assert_eq!(path_arg("a b/c.rs"), "a b/c.rs");
    assert_eq!(path_arg("\"odd\"\nname"), r#""\"odd\"\nname""#);
}

/// About 2,000 commits on a main line with a merged feature branch every tenth commit and a
/// tag every two hundred, shaped like Orbital's history.
fn synthetic(commits: usize) -> (Vec<u8>, Mark) {
    let people = [
        Sig {
            name: "Ilse Varga",
            email: "ilse.varga@example.com",
            time: 0,
            tz_minutes: 60,
        },
        Sig {
            name: "Wen Castellano",
            email: "wen.castellano@example.com",
            time: 0,
            tz_minutes: -480,
        },
    ];
    let at = |i: usize| Sig {
        time: 1_728_288_000 + i as i64 * 1_800,
        ..people[i % 2]
    };
    let mut h = History::new();
    let file = |h: &mut History, i: usize, n: usize| {
        let path = format!("src/mod{}.rs", n % 40);
        let blob = h.blob(
            format!("pub const STEP: u32 = {i};\n")
                .repeat(1 + n % 7)
                .as_bytes(),
        );
        Change::Put {
            path,
            mode: mode_for("x.rs"),
            blob,
        }
    };
    let first = file(&mut h, 0, 0);
    let mut main = h.commit(&[], at(0), at(0), "Start Orbital", &[first]);
    let mut i = 1;
    while i < commits {
        if i % 10 == 0 && i + 3 < commits {
            let mut side = main;
            for k in 0..2 {
                let c = file(&mut h, i + k, i + k + 1);
                side = h.commit(
                    &[side],
                    at(i + k),
                    at(i + k),
                    &format!("Feature step {}", i + k),
                    &[c],
                );
            }
            let c = file(&mut h, i + 2, i);
            main = h.commit(
                &[main],
                at(i + 2),
                at(i + 2),
                &format!("Fix {}", i + 2),
                &[c],
            );
            let msg = format!(
                "Merge branch 'feature/f{i}' into 'main'\n\nFeature {i}\n\nSee merge request orbital/orbital!{i}"
            );
            let c = file(&mut h, i + 3, i + 1);
            main = h.commit(&[main, side], at(i + 3), at(i + 3), &msg, &[c]);
            i += 4;
        } else {
            let c = file(&mut h, i, i);
            main = h.commit(&[main], at(i), at(i), &format!("Tune step {i}"), &[c]);
            i += 1;
        }
        if i % 200 == 0 {
            h.tag(&format!("v0.{}.0", i / 200), main, at(i), "Release\n");
        }
    }
    h.reset("refs/heads/main", main);
    assert_eq!(h.commits(), commits);
    (h.finish(), main)
}

#[test]
fn two_thousand_commits_import_fast_and_identically() {
    let (stream, tip) = synthetic(2_000);
    let mut ids = Vec::new();
    for _ in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        let marks = dir.path().join("marks");
        let started = Instant::now();
        fast_import(&dir.path().join(".git"), &stream, Some(&marks)).unwrap();
        let took = started.elapsed();
        eprintln!(
            "fast-import of 2,000 commits ({} bytes): {took:?}",
            stream.len()
        );
        assert!(took.as_secs() < 30, "2,000 commits took {took:?}");
        assert_eq!(git(dir.path(), &["rev-list", "--count", "main"]), "2000");
        assert_eq!(
            read_marks(&marks)[&tip],
            git(dir.path(), &["rev-parse", "main"])
        );
        let mut marks: Vec<_> = read_marks(&marks).into_iter().collect();
        marks.sort();
        ids.push((
            marks,
            git(
                dir.path(),
                &["for-each-ref", "--format=%(objectname) %(refname)"],
            ),
        ));
    }
    assert_eq!(
        ids[0], ids[1],
        "the same stream gives the same objects and refs"
    );
    assert_eq!(
        synthetic(2_000).0,
        stream,
        "the same history gives the same stream"
    );
}

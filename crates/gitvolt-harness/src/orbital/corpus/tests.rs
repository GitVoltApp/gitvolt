use super::*;

const SAMPLE: &str = r#"#; a corpus comment
#file crates/demo/src/lib.rs
#header v1 @start
//! A demo.

use std::fmt;
#const SPEED v1 @start
/// How fast.
pub const SPEED: f32 = 12.5;
#item greet v1 @start "Add the greeting"
pub fn greet() -> &'static str {
    "hello"
}
#item greet v2 @polish "Greet more warmly\n\nPeople asked for \"there\"."
pub fn greet() -> &'static str {
    "hello there"
}

#test greet_says_hello v1 @start "Test the greeting"
#[test]
fn greet_says_hello() {
    assert!(greet().starts_with("hello"));
}
#item old v1 @start "Add a helper"
pub fn old() {}
#item old v2 @polish "Remove the helper" !removed
#file README.md
#whole v1 @start "Write the readme"
# Demo

A demo.
"#;

fn first(c: &Corpus, path: &str) -> String {
    let f = c.file(path).unwrap();
    c.render(path, |k| f.blocks.iter().find(|b| b.key(path) == k).map(|_| (1, None))).unwrap()
}

#[test]
fn parses_blocks_versions_and_messages() {
    let c = Corpus::from_sources(&[("sample.txt", SAMPLE)]).unwrap();
    assert_eq!(c.files.len(), 2);
    let lib = &c.files[0];
    let kinds: Vec<(Kind, &str, usize)> =
        lib.blocks.iter().map(|b| (b.kind, b.name.as_str(), b.versions.len())).collect();
    assert_eq!(
        kinds,
        [
            (Kind::Header, "", 1),
            (Kind::Const, "SPEED", 1),
            (Kind::Item, "greet", 2),
            (Kind::Test, "greet_says_hello", 1),
            (Kind::Item, "old", 2)
        ]
    );
    assert_eq!(lib.blocks[2].versions[1].message.as_deref(), Some("Greet more warmly\n\nPeople asked for \"there\"."));
    assert!(lib.blocks[4].versions[1].removed);
    assert_eq!(
        lib.blocks[2].versions[0].text, "pub fn greet() -> &'static str {\n    \"hello\"\n}\n",
        "trailing blank lines dropped"
    );
    assert!(c.files[1].is_whole());
    assert_eq!(c.tagged("polish").len(), 2);
    assert_eq!(c.tagged("polish")[0], Tagged { file: 0, block: 2, version: 1 });
}

#[test]
fn renders_a_rust_file_in_rustfmt_shape() {
    let c = Corpus::from_sources(&[("sample.txt", SAMPLE)]).unwrap();
    assert_eq!(
        first(&c, "crates/demo/src/lib.rs"),
        "//! A demo.\n\nuse std::fmt;\n\n/// How fast.\npub const SPEED: f32 = 12.5;\n\npub fn greet() -> &'static str {\n    \"hello\"\n}\n\npub fn old() {}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn greet_says_hello() {\n        assert!(greet().starts_with(\"hello\"));\n    }\n}\n"
    );
    assert_eq!(first(&c, "README.md"), "# Demo\n\nA demo.\n");
}

#[test]
fn renders_later_versions_tunes_and_removals() {
    let c = Corpus::from_sources(&[("sample.txt", SAMPLE)]).unwrap();
    let path = "crates/demo/src/lib.rs";
    let text = c
        .render(path, |k| match k.split_once('#').map(|x| x.1) {
            Some("const:SPEED") => Some((1, Some("14.0".into()))),
            Some("item:greet") | Some("item:old") => Some((2, None)),
            Some(_) => Some((1, None)),
            None => None,
        })
        .unwrap();
    assert!(text.contains("pub const SPEED: f32 = 14.0;") && text.contains("hello there") && !text.contains("fn old"));
    assert_eq!(c.render(path, |k| (!k.ends_with("#header")).then_some((1, None))), None, "no header, no file");
}

#[test]
fn a_removed_const_and_an_empty_whole_file() {
    let text = "#file src/lib.rs\n#header v1 @x\n//! Lib.\n#const OLD v1 @x\npub const OLD: u32 = 4;\n#const OLD v2 @y !removed\n#const NEW v1 @y\npub const NEW: u32 = 5;\n#file rustfmt.toml\n#whole v1 @x \"Add an empty rustfmt config\"\n";
    let c = Corpus::from_sources(&[("t.txt", text)]).unwrap();
    let at = |n: u16| move |k: &str| Some((if k.ends_with(":OLD") { n } else { 1 }, None));
    assert!(c.render("src/lib.rs", at(1)).unwrap().contains("pub const OLD: u32 = 4;"));
    assert_eq!(c.render("src/lib.rs", at(2)).unwrap(), "//! Lib.\n\npub const NEW: u32 = 5;\n");
    assert_eq!(c.render("rustfmt.toml", |_| Some((1, None))).unwrap(), "");
}

#[test]
fn rejects_malformed_corpora() {
    for (bad, why) in [
        ("#item a v1 @x \"m\"\nfn a() {}\n", "before any #file"),
        ("#file a.rs\n#item a v2 @x \"m\"\n", "v2 follows v0"),
        ("#file a.rs\n#item a v1 @x\n", "need a message"),
        ("#file a.rs\nloose text\n", "outside a block"),
        ("#file a.rs\n#item a v1 @x \"bad \\q\"\n", "escape"),
        ("#file a.md\n#whole v1 @x \"m\"\nx\n#item b v1 @x \"m\"\n", "whole file"),
    ] {
        let err = parse("bad.txt", bad).unwrap_err();
        assert!(err.contains(why) && err.starts_with("bad.txt:"), "{bad:?}: {err}");
    }
}

/// The rules a corpus writer is most likely to trip over, each with an error that says which.
#[test]
fn rejects_what_the_format_forbids() {
    const H: &str = "#file a.rs\n#header v1 @x\n//! A.\n";
    for (bad, line, why) in [
        (format!("{H}#iten a v1 @x \"Add a\"\nfn a() {{}}\n"), 4, "unknown directive #iten"),
        (format!("{H}#item\n"), 4, "#item <name> v<N>"),
        (format!("{H}#header v2 @y\n//! B.\n#header v3 @z \"M\" !removed\n"), 6, "a #header can't be !removed"),
        (format!("{H}#item a v1 @x \"Add a\" !removed\n"), 4, "v1 can't be !removed"),
        (
            format!("{H}#item a v1 @x \"Add a\"\nfn a() {{}}\n#item a v2 @x \"Drop a\" !removed\nfn a() {{}}\n"),
            7,
            "!removed version has no text",
        ),
        (format!("{H}#item a v1 @x \"Add a\"\n"), 4, "has no text"),
        (format!("{H}#item a v1 @x \"Add a\"\n\nfn a() {{}}\n"), 4, "starts with a blank line"),
        (
            format!(
                "{H}#item a v1 @x \"Add a\"\nfn a() {{}}\n#item b v1 @x \"Add b\"\nfn b() {{}}\n#item a v2 @x \"Grow a\"\nfn a() {{}}\n"
            ),
            8,
            "written together",
        ),
        (format!("{H}#item a v1 @X \"Add a\"\nfn a() {{}}\n"), 4, "feature slug"),
        (format!("{H}#item a-b v1 @x \"Add a\"\nfn a() {{}}\n"), 4, "a Rust identifier"),
        (format!("{H}#item a v1 @x \"Add a\\nmore\"\nfn a() {{}}\n"), 4, "blank line"),
        (format!("{H}#item a v1 @x \"\"\nfn a() {{}}\n"), 4, "empty message"),
        (format!("{H}#const SPEED v1 @x\npub const PACE: f32 = 1.0;\n"), 4, "pub const SPEED:"),
        (format!("{H}#const SPEED v1 @x\npub const SPEED: f32 = 1e3;\n"), 4, "plain number"),
        (format!("{H}#const SPEED v1 @x\npub const SPEED: f32 = 1.0f32;\n"), 4, "plain number"),
        (format!("{H}#const SPEED v1 @x\n// Fast.\npub const SPEED: f32 = 1.0;\n"), 4, "doc comment lines"),
        (format!("{H}#test t v1 @x \"Test it\"\nfn t() {{}}\n"), 4, "#[test]"),
        (format!("{H}#test t v1 @x \"Test it\"\n#[test]\nfn u() {{}}\n"), 4, "fn t("),
        ("#file a.rs\n#item a v1 @x \"Add a\"\nfn a() {}\n".into(), 1, "has no #header"),
        ("#file a.md\n#header v1 @x\n# A\n".into(), 2, "only in a .rs file"),
        ("#file a.md\n\n#file b.md\n#whole v1 @x \"Add b\"\nb\n".into(), 1, "has no blocks"),
        ("#file a.md\n#whole v1 @x \"Add a\"\na\n#file a.md\n".into(), 4, "a.md twice"),
        ("#file /a.md\n".into(), 1, "a relative path"),
        (
            format!("{H}#const FRAME v1 @x\npub const FRAME: Color = Color::rgb(1, 2, 3);\n"),
            4,
            "typed constants like `Color` go in an #item",
        ),
        (
            format!("{H}#const SHIPS v1 @x\npub const SHIPS: [&str; 2] = [\"scout\", \"hauler\"];\n"),
            4,
            "arrays, expressions",
        ),
        (
            "#file press/press.css\n#whole v1 @x \"Style the press page\"\nbody {}\n#header {\n".into(),
            4,
            "use a class or `header#header`",
        ),
    ] {
        let err = parse("bad.txt", &bad).unwrap_err();
        assert!(err.starts_with(&format!("bad.txt:{line}: ")) && err.contains(why), "{bad:?}: {err}");
    }
    let twice = Corpus::from_sources(&[
        ("one.txt", "#file a.md\n#whole v1 @x \"Add a\"\na\n"),
        ("two.txt", "#file a.md\n#whole v1 @y \"Add a\"\na\n"),
    ]);
    assert_eq!(twice.unwrap_err(), "two.txt:1: a.md is already in one.txt");
}

#[test]
fn content_lines_that_look_like_directives_but_are_not() {
    let text = "#file a.rs\n#header v1 @x\n#![allow(dead_code)]\n//! A.\n#test t v1 @x \"Test it\"\n#[test]\nfn t() {}\n#file .gitlab-ci.yml\n#whole v1 @x \"Add CI\"\n# Stages\nstages:\n  - test\n#file run.sh\n#whole v1 @x \"Add the run script\"\n#!/bin/sh\n#; dropped\necho run\n";
    let files = parse("ok.txt", text).unwrap();
    assert_eq!(files[0].blocks[0].versions[0].text, "#![allow(dead_code)]\n//! A.\n");
    assert_eq!(files[1].blocks[0].versions[0].text, "# Stages\nstages:\n  - test\n");
    assert_eq!(files[2].blocks[0].versions[0].text, "#!/bin/sh\necho run\n");
}

#[test]
fn tuning_keeps_the_literals_shape_and_always_changes_it() {
    assert_eq!(tune("40", 1.1), "44");
    assert_eq!(tune("40", 1.0), "41");
    assert_eq!(tune("2.50", 1.2), "3.00");
    assert_eq!(tune("0.5", 1.0), "0.6");
    assert_eq!(tune("1_000", 1.5), "1_500");
    assert_eq!(tune("12_000", 0.9), "10_800");
    let text = "/// Doc.\npub const MAX: u32 = 40;\n";
    assert_eq!(literal_of(text), Some("40"));
    assert_eq!(retune(text, "44").unwrap(), "/// Doc.\npub const MAX: u32 = 44;\n");
}

#[test]
fn tuning_never_flips_a_sign_or_drops_the_grouping() {
    assert_eq!(tune("0", 0.5), "1");
    assert_eq!(tune("0.0", 0.9), "0.1");
    assert_eq!(tune("-0.01", 0.4), "0.00");
    assert_eq!(tune("-2.0", 1.5), "-3.0");
    assert_eq!(tune("1_500.0", 1.1), "1_650.0");
    assert_eq!(tune("999", 1.002), "1001");
    assert_eq!(literal_of("pub const DRAG: f32 = -0.25;\n"), Some("-0.25"));
    assert_eq!(retune("pub const A: u8 = 1;\n/// After.\n", "2").unwrap(), "pub const A: u8 = 2;\n/// After.\n");
}

#[test]
fn messages_pools_and_fill() {
    let m = Messages::parse("[tune-up]\nRaise {what} to {new}\nBump {what}\n\n[empty-ok]\nX\n").unwrap();
    assert_eq!(m.pool("tune-up").len(), 2);
    assert_eq!(fill("Raise {what} to {new}", &[("what", "the thrust"), ("new", "44")]), "Raise the thrust to 44");
    assert!(Messages::parse("orphan line\n").is_err());
    assert!(Messages::parse("[a]\nRaise {thing}\n").unwrap_err().contains("{thing}"));
    assert!(Messages::parse("[a]\nX\n[a]\nY\n").unwrap_err().contains("twice"));
    let mut rng = Rng::new(3);
    assert!(m.pool("tune-up").contains(&m.pick("tune-up", &mut rng)));
}

#[test]
fn house_style_and_fiction_checks() {
    assert!(subject_ok("Soften gravity near a body's centre").is_ok());
    assert!(subject_ok("fixup! Draw the cargo gauge").is_ok());
    for bad in ["soften gravity", "Soften gravity.", "feat: soften gravity", "Fix: thing", &"Long ".repeat(20)] {
        assert!(subject_ok(bad).is_err(), "{bad}");
    }
    assert!(
        check_fictional("See https://gitlab.example.com/orbital/orbital/-/issues/4 or mail ilse.varga@example.com")
            .is_ok()
    );
    assert!(check_fictional("<svg xmlns=\"http://www.w3.org/2000/svg\">").is_ok());
    assert!(check_fictional("let x = n @ 1..=3;").is_ok());
    for bad in [
        "https://github.com/someone/thing",
        "see crates.io",
        "mail me@realmail.net",
        "token glpat-abc",
        "http://orbital.dev/x",
    ] {
        assert!(check_fictional(bad).is_err(), "{bad}");
    }
}

#[test]
fn house_style_edges() {
    for ok in [
        "WIP",
        "Merge branch 'feature/x' into 'main'",
        "Balance: fuel cells base price 40 → 44",
        "Fix the docking chime playing twice",
        "Revert \"Soften gravity\"",
    ] {
        subject_ok(ok).unwrap();
    }
    for bad in ["", " Leading space", "Trailing space ", "Docs(readme): tidy", "squash! lower"] {
        assert!(subject_ok(bad).is_err(), "{bad:?}");
    }
    assert!(subject_ok(&"x".repeat(71).replacen('x', "X", 1)).is_ok());
}

#[test]
fn fiction_check_finds_bare_hosts_in_prose_only() {
    for ok in [
        "let fast = self.dev_mode && c.xyz.length() > 0.0;",
        "use std::io;\nmod net;\nlet n = self.net.peers.len();",
        "@group(0) @binding(1) var tex: texture_2d<f32>;",
    ] {
        check_fictional_file("src/lib.rs", ok).unwrap_or_else(|e| panic!("{ok:?}: {e}"));
    }
    for (path, ok) in [
        ("Cargo.toml", "[profile.dev]\nopt-level = 1\n"),
        ("src/physics.rs", "let pull = body.com * G;\n"),
        ("src/app.rs", "let input = ctx.io.read();\n"),
        ("src/ship.rs", "let left = fuel.de / fuel.capacity;\n"),
        ("README.md", "See README.md, e.g. Cargo.toml and lib.rs at v0.1.0, or https://orbital.example.com.\n"),
        (
            "docs/x.md",
            "Run it on http://localhost:8080/ or mail press@orbital.example.com; assets on https://cdn.example.net/x.js",
        ),
    ] {
        check_fictional_file(path, ok).unwrap_or_else(|e| panic!("{path} {ok:?}: {e}"));
    }
    for (path, bad) in [
        ("docs/devlog/2025-01-x.md", "Our itch.io page is up"),
        ("CONTRIBUTING.md", "Join us at discord.gg/orbital."),
        ("LICENSE", "Download from orbital.dev"),
        ("src/lib.rs", "/// Mirrors the layout on orbital.dev.\npub struct Layout;\n"),
        ("Cargo.toml", "# Published on orbital.dev\n[package]\n"),
        ("src/lib.rs", "-----BEGIN OPENSSH PRIVATE KEY-----"),
        ("src/lib.rs", "// see docs.rs/glam"),
        ("src/lib.rs", "const URL: &str = \"https://orbital.dev/api\";"),
    ] {
        assert!(check_fictional_file(path, bad).is_err(), "{path}: {bad}");
    }
}

#[test]
fn roadmap_order_is_checked_per_block() {
    let features = "a | feature | ilse | 3 | main | merged | A\n  > Desc\nb | feature | ilse | 5 | main | direct | B\nc | feature | teodor | 9 | main | draft | C\n";
    let ok = Corpus::from_sources(&[("t.txt", "#file a.md\n#whole v1 @a \"Add a\"\na\n#whole v2 @b \"Grow a\"\naa\n")])
        .unwrap();
    assert!(roadmap_errors(&ok, features).is_empty());
    let bad =
        Corpus::from_sources(&[("t.txt", "#file a.md\n#whole v1 @b \"Add a\"\na\n#whole v2 @a \"Grow a\"\naa\n")])
            .unwrap();
    assert_eq!(roadmap_errors(&bad, features), ["a.md v2: @a (milestone 3) comes before v1's @b (milestone 5)"]);
    let unmerged =
        Corpus::from_sources(&[("t.txt", "#file a.md\n#whole v1 @c \"Add a\"\na\n#whole v2 @a \"Grow a\"\naa\n")])
            .unwrap();
    assert!(roadmap_errors(&unmerged, features).is_empty(), "a draft never lands on main, so it sets no order");
}

/// Per block, each version's feature milestone (from `features`) against the latest before it.
/// Only features that land on main (`merged`, `direct`) count: the others' versions stay on
/// their branches.
fn roadmap_errors(c: &Corpus, features: &str) -> Vec<String> {
    let milestone: BTreeMap<&str, u32> = features
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(['#', ' ', '\t']))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('|').map(str::trim).collect();
            matches!(f.get(5), Some(&"merged" | &"direct")).then_some((*f.first()?, f.get(3)?.parse().ok()?))
        })
        .collect();
    let mut errors = Vec::new();
    for f in &c.files {
        for b in &f.blocks {
            let mut latest: Option<(&Version, u32)> = None;
            for v in &b.versions {
                let Some(&m) = milestone.get(v.feature.as_str()) else {
                    continue;
                };
                match latest {
                    Some((before, at)) if m < at => errors.push(format!(
                        "{} v{}: @{} (milestone {m}) comes before v{}'s @{} (milestone {at})",
                        b.key(&f.path),
                        v.n,
                        v.feature,
                        before.n,
                        before.feature
                    )),
                    Some((_, at)) if m == at => {}
                    _ => latest = Some((v, m)),
                }
            }
        }
    }
    errors
}

/// Per block, each version whose text is the same as the version before it: a step that would
/// change nothing. A `!removed` version and the one that brings the block back are exempt.
fn repeated_versions(c: &Corpus) -> Vec<String> {
    let mut out = Vec::new();
    for f in &c.files {
        for b in &f.blocks {
            for pair in b.versions.windows(2) {
                let (before, v) = (&pair[0], &pair[1]);
                if !before.removed && !v.removed && before.text == v.text {
                    out.push(format!("{} v{} repeats v{}", b.key(&f.path), v.n, before.n));
                }
            }
        }
    }
    out
}

#[test]
fn a_version_that_repeats_its_predecessor_is_found() {
    let c = Corpus::from_sources(&[(
        "t.txt",
        "#file a.md\n#whole v1 @a \"Add a\"\na\n#whole v2 @b \"Grow a\"\na\n#whole v3 @b \"Drop a\" !removed\n#whole v4 @b \"Bring a back\"\na\n#whole v5 @b \"Grow a\"\naa\n",
    )])
    .unwrap();
    assert_eq!(repeated_versions(&c), ["a.md v2 repeats v1"]);
}

// --- Guards over the real corpus (they grow with it) ---

fn every_version(c: &Corpus) -> Vec<(&File, &Block, &Version)> {
    c.files.iter().flat_map(|f| f.blocks.iter().flat_map(move |b| b.versions.iter().map(move |v| (f, b, v)))).collect()
}

#[test]
fn the_corpus_parses_and_tags_known_features() {
    let c = Corpus::load();
    let slugs = feature_slugs(FEATURES);
    for (f, b, v) in every_version(&c) {
        assert!(slugs.contains(&v.feature), "{} {} v{}: unknown feature @{}", f.path, b.name, v.n, v.feature);
    }
    Messages::load();
}

#[test]
fn block_versions_follow_the_roadmap() {
    let errors = roadmap_errors(&Corpus::load(), FEATURES);
    assert!(
        errors.is_empty(),
        "a block's versions on merged and direct features must come in milestone order:\n{}",
        errors.join("\n")
    );
}

#[test]
fn no_version_repeats_its_predecessor() {
    let repeats = repeated_versions(&Corpus::load());
    assert!(repeats.is_empty(), "every version of a block must change it:\n{}", repeats.join("\n"));
}

#[test]
fn corpus_messages_follow_the_house_style() {
    for (f, b, v) in every_version(&Corpus::load()) {
        if let Some(m) = &v.message {
            subject_ok(m.lines().next().unwrap_or(""))
                .unwrap_or_else(|e| panic!("{} {} v{}: {e}", f.path, b.name, v.n));
        }
    }
}

#[test]
fn const_literals_are_plain_numbers() {
    for (f, b, v) in every_version(&Corpus::load()) {
        if b.kind == Kind::Const && !v.removed {
            let lit =
                literal_of(&v.text).unwrap_or_else(|| panic!("{} {}: no `const NAME: T = n;` line", f.path, b.name));
            let plain = lit.replace('_', "");
            assert!(
                plain.parse::<i64>().is_ok()
                    || (plain.contains('.') && plain.parse::<f64>().is_ok() && !plain.contains('e')),
                "{} {}: {lit}",
                f.path,
                b.name
            );
        }
    }
}

#[test]
fn corpus_is_fictional() {
    check_fictional_file("features.txt", FEATURES).unwrap();
    check_fictional_file("messages.txt", MESSAGES).unwrap();
    for (f, b, v) in every_version(&Corpus::load()) {
        check_fictional_file("path.txt", &f.path).unwrap_or_else(|e| panic!("{}: {e}", f.path));
        check_fictional_file(&f.path, &v.text).unwrap_or_else(|e| panic!("{} {} v{}: {e}", f.path, b.name, v.n));
        if let Some(m) = &v.message {
            check_fictional_file("COMMIT_EDITMSG", m)
                .unwrap_or_else(|e| panic!("{} {} v{}'s message: {e}", f.path, b.name, v.n));
        }
    }
}

/// Whether rustfmt is missing: then the rustfmt tests skip, except under CI, where they fail.
fn no_rustfmt() -> bool {
    if std::process::Command::new("rustfmt").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return false;
    }
    assert!(std::env::var_os("CI").is_none(), "rustfmt is missing, and CI runs the rustfmt guard");
    eprintln!("notice: rustfmt not found, so the rendered Rust isn't checked");
    true
}

/// The files `mod` lines in `text` (at `path`) point to, both spellings.
fn module_files(path: &str, text: &str) -> Vec<String> {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let base = match file {
        "lib.rs" | "main.rs" | "mod.rs" => dir.to_string(),
        _ => format!("{dir}/{}", file.trim_end_matches(".rs")),
    };
    text.lines()
        .filter_map(|l| {
            let l = l.trim().strip_prefix("pub ").or_else(|| l.trim().strip_prefix("pub(crate) ")).unwrap_or(l.trim());
            l.strip_prefix("mod ")?.strip_suffix(';')
        })
        .flat_map(|m| [format!("{base}/{m}.rs"), format!("{base}/{m}/mod.rs")])
        .map(|p| p.trim_start_matches('/').to_string())
        .collect()
}

/// Renders every Rust file once per version number into `<tmp>/v<N>/<path>`, each block at
/// its vN (or its last below that, skipped while removed), so every version of every block
/// meets rustfmt. The `v1` tree is the first state, the last tree the latest; each tree keeps
/// the paths so `mod` lines resolve. rustfmt gets only the files no `mod` line reaches (it follows
/// those itself), a few hundred at a time: Windows allows a command line 32,767 characters.
fn rustfmt_check(c: &Corpus) -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("rustfmt.toml"), "").unwrap();
    let rust: Vec<&File> = c.files.iter().filter(|f| f.path.ends_with(".rs")).collect();
    let rounds = rust.iter().flat_map(|f| f.blocks.iter().map(|b| b.versions.len())).max().unwrap_or(0);
    let mut paths = Vec::new();
    for round in 0..rounds {
        let mut rendered = Vec::new();
        for f in &rust {
            let text = c.render(&f.path, |k| {
                let b = f.blocks.iter().find(|b| b.key(&f.path) == k)?;
                Some((b.versions[round.min(b.versions.len() - 1)].n, None))
            });
            if let Some(text) = text {
                let p = dir.path().join(format!("v{}", round + 1)).join(&f.path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, &text).unwrap();
                rendered.push((f.path.as_str(), text, p));
            }
        }
        let children: Vec<String> = rendered.iter().flat_map(|(path, text, _)| module_files(path, text)).collect();
        paths
            .extend(rendered.into_iter().filter(|(path, _, _)| !children.iter().any(|c| c == path)).map(|(_, _, p)| p));
    }
    let (mut clean, mut stdout, mut stderr) = (true, String::new(), String::new());
    for some in paths.chunks(300) {
        let out = std::process::Command::new("rustfmt")
            .args(["--edition", "2024", "--check"])
            .args(some.iter().map(|p| p.strip_prefix(dir.path()).unwrap()))
            .current_dir(dir.path())
            .output()
            .unwrap();
        clean &= out.status.success();
        stdout += &String::from_utf8_lossy(&out.stdout);
        stderr += &String::from_utf8_lossy(&out.stderr);
    }
    if clean {
        return Ok(());
    }
    let trees = "a vN/ tree holds each block at its vN, or its last below that";
    if !stderr.trim().is_empty() {
        return Err(format!(
            "rustfmt couldn't read the rendered Rust ({trees}): a `mod` line without its file, or a syntax error?\n{stderr}{stdout}"
        ));
    }
    Err(format!(
        "rendered Rust isn't laid out as rustfmt would ({trees}). \
             Run `rustfmt --edition 2024` on a scratch copy of the rendered file and copy its layout back into the block:\n{stdout}"
    ))
}

#[test]
fn the_rustfmt_check_sees_every_version_and_resolves_modules() {
    if no_rustfmt() {
        return;
    }
    let good = "#file src/lib.rs\n#header v1 @x\n//! Lib.\n\npub mod a;\n#file src/a.rs\n#header v1 @x\n//! A.\n#item a v1 @x \"Add a\"\npub fn a() {}\n";
    rustfmt_check(&Corpus::from_sources(&[("t.txt", good)]).unwrap()).unwrap();
    let middle =
        format!("{good}#item a v2 @x \"Grow a\"\npub fn a( ) {{}}\n#item a v3 @x \"Shrink a\"\npub fn a() {{}}\n");
    let err = rustfmt_check(&Corpus::from_sources(&[("t.txt", &middle)]).unwrap()).unwrap_err();
    assert!(err.replace('\\', "/").contains("/v2/src/a.rs") && err.contains("laid out"), "{err}");
    assert_eq!(err.matches("Diff in").count(), 1, "a.rs is checked once, through lib.rs's `mod a;`: {err}");
    let missing = good.replace("pub mod a;", "pub mod a;\npub mod b;");
    let err = rustfmt_check(&Corpus::from_sources(&[("t.txt", &missing)]).unwrap()).unwrap_err();
    assert!(err.contains("couldn't read") && err.contains("b.rs"), "{err}");
}

#[test]
fn rust_files_are_rustfmt_clean() {
    if no_rustfmt() {
        return;
    }
    rustfmt_check(&Corpus::load()).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn features_are_well_formed() {
    const KINDS: [&str; 8] = ["feature", "fix", "art", "audio", "docs", "balance", "chore", "experiment"];
    const PEOPLE: [&str; 6] = ["ilse", "teodor", "noor", "kasimir", "wen", "rafe"];
    /// The brief's lines, verbatim: the root commit and the roadmap's named features.
    const REQUIRED: [&str; 10] = [
        "workspace-setup | chore | ilse | 1 | main | direct | Set up the Cargo workspace and the core crate",
        "multiplayer | experiment | teodor | 18 | main | long-lived | Prototype lockstep multiplayer",
        "hd-sprites | art | noor | 38 | main | open | Draw the ships at twice the resolution",
        "trade-routes | feature | wen | 38 | main | diverged | Plan multi-stop trade routes",
        "autopilot | feature | kasimir | 39 | main | unpushed:2 | Add an autopilot for transfer burns",
        "station-ui | feature | wen | 39 | main | remote-ahead:2 | Rework the station screen",
        "fuel-rework | balance | ilse | 39 | main | conflict | Burn less fuel per unit of thrust and make fuel cells dearer",
        "hud-polish | feature | kasimir | 39 | main | irebase | Polish the HUD gauges",
        "press-kit-2 | docs | noor | 40 | main | draft | Refresh the press kit for 1.2",
        "wormholes | feature | teodor | 40 | main | draft | Prototype wormholes between sectors",
    ];
    fn emoji(c: char) -> bool {
        matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0xFE0F)
    }
    let mut slugs = Vec::new();
    let mut rows: Vec<Vec<&str>> = Vec::new();
    let mut descriptions = 0;
    let mut first = true;
    for line in FEATURES.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        assert_eq!(line, line.trim_end(), "trailing spaces: {line:?}");
        if line.starts_with(' ') {
            let d = line.trim_start();
            if let Some(text) = d.strip_prefix("> ") {
                descriptions += 1;
                assert!(
                    text.starts_with(|c: char| c.is_ascii_uppercase()),
                    "{line:?}: a description starts with a capital letter"
                );
                assert!(!text.chars().any(emoji), "{line:?}: no emoji in a description");
            } else if let Some(later) = d.strip_prefix("later: ") {
                assert!(["release", "unwritten"].contains(&later), "{line:?}: later: release or later: unwritten");
            } else {
                assert!(d.starts_with("asset "), "detail line {line:?}");
                if let Some(m) =
                    d.strip_prefix("asset ").and_then(|a| a.split_once('"')).map(|(_, m)| m.trim_end_matches('"'))
                {
                    subject_ok(m).unwrap();
                }
            }
            continue;
        }
        let f: Vec<&str> = line.split('|').map(str::trim).collect();
        assert_eq!(f.len(), 7, "{line}");
        if first {
            assert_eq!((f[0], f[5]), ("workspace-setup", "direct"));
            first = false;
        }
        assert!(!slugs.contains(&f[0]), "{} twice", f[0]);
        slugs.push(f[0]);
        assert!(f[0].bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'), "{}", f[0]);
        assert!(KINDS.contains(&f[1]) && PEOPLE.contains(&f[2]), "{line}");
        assert!((1..=40).contains(&f[3].parse::<u32>().unwrap()), "{line}");
        assert!(["main", "release/1.0", "release/1.1", "release/1.2"].contains(&f[4]), "{line}");
        let fate_ok = ["merged", "direct", "open", "draft", "long-lived", "diverged", "conflict", "irebase"]
            .contains(&f[5])
            || f[5]
                .strip_prefix("unpushed:")
                .or_else(|| f[5].strip_prefix("remote-ahead:"))
                .is_some_and(|n| n.parse::<u8>().is_ok());
        assert!(fate_ok, "{line}");
        subject_ok(f[6]).unwrap_or_else(|e| panic!("{e}"));
        rows.push(f.clone());
    }
    let n = rows.len();
    assert!((170..=210).contains(&n), "{n} features");
    for req in REQUIRED {
        assert!(FEATURES.lines().any(|l| l == req), "the brief's line is missing or changed: {req}");
    }
    for (who, min) in [("ilse", 32), ("teodor", 28), ("noor", 22), ("kasimir", 24), ("wen", 28), ("rafe", 24)] {
        let count = rows.iter().filter(|f| f[2] == who).count();
        assert!(count >= min, "{who} has {count} features; the brief asks for at least {min}");
    }
    for (target, count) in [("release/1.0", 2), ("release/1.1", 2), ("release/1.2", 5)] {
        let fixes: Vec<&Vec<&str>> = rows.iter().filter(|f| f[4] == target).collect();
        assert_eq!(fixes.len(), count, "features targeting {target}");
        assert!(fixes.iter().all(|f| f[1] == "fix" && f[5] == "merged"), "the {target} lines are merged fixes");
    }
    let direct = rows.iter().filter(|f| f[5] == "direct").count();
    assert!(direct * 100 >= 12 * n && direct * 100 <= 18 * n, "{direct} of {n} features are direct (12 to 18 percent)");
    assert!(
        descriptions * 10 >= 4 * n && descriptions * 10 <= 8 * n,
        "{descriptions} MR descriptions for {n} features (4 to 8 per 10)"
    );
    let msgs = Messages::load();
    for (pool, min) in [
        ("tune-up", 25),
        ("tune-down", 25),
        ("tune-cell", 25),
        ("bump-dep", 25),
        ("review", 25),
        ("review-up", 12),
        ("review-down", 12),
    ] {
        assert!(msgs.pool(pool).len() >= min, "[{pool}]");
        for t in msgs.pool(pool) {
            let filled = fill(
                t,
                &[
                    ("what", "the main thruster force"),
                    ("old", "40"),
                    ("new", "44"),
                    ("row", "Fuel cells"),
                    ("column", "base price"),
                    ("dep", "wgpu"),
                    ("version", "25.0.2"),
                ],
            );
            subject_ok(&filled).unwrap_or_else(|e| panic!("[{pool}] {e}"));
        }
    }
}

use super::*;
use crate::orbital::corpus::{FEATURES, subject_ok};

const CORPUS: &str = r#"#file crates/x/src/lib.rs
#header v1 @first
//! X.
#header v2 @second
//! X, faster.
#const SPEED v1 @first
pub const SPEED: f32 = 10.0;
#item go v1 @first "Add go"
pub fn go() {}
#item go v2 @second "Make go faster"
pub fn go() {
    let _ = SPEED;
}
#file README.md
#whole v1 @first "Write the readme"
# X
"#;
const FEATURES_T: &str = "# comment\nfirst | chore | ilse | 1 | main | direct | Start X\n  asset assets/a.png v1 \"Draw a\"\nsecond | feature | teodor | 2 | main | merged | Make X faster\n  > Faster now.\n  > Really.\nthird | balance | wen | 3 | main | conflict | Rework X\n";
const REVIEW: &str = "[review-up]\nTweak {what} up after review\n[review-down]\nTweak {what} down after review\n";

fn stub(path: &str, v: u16) -> Rc<[u8]> {
    Rc::from(format!("{path}@{v}").into_bytes())
}

fn plans() -> Vec<FeaturePlan> {
    let corpus = Corpus::from_sources(&[("t.txt", CORPUS)]).unwrap();
    let features = parse_features(FEATURES_T).unwrap();
    plan(&corpus, &features, &Messages::parse(REVIEW).unwrap(), &stub, &mut Rng::new(1)).unwrap()
}

fn plan_of(corpus: &str, features: &str) -> Result<Vec<FeaturePlan>, String> {
    let corpus = Corpus::from_sources(&[("t.txt", corpus)]).unwrap();
    plan(&corpus, &parse_features(features).unwrap(), &Messages::parse("").unwrap(), &stub, &mut Rng::new(1))
}

fn subjects(p: &FeaturePlan) -> Vec<&str> {
    p.steps.iter().map(|s| subject(&s.message)).collect()
}

fn keys(s: &Step) -> Vec<&str> {
    s.edits.iter().map(|e| e.key.as_str()).collect()
}

const F: &str = "f | feature | ilse | 1 | main | direct | F\n";

#[test]
fn a_branch_name_does_not_repeat_its_kind() {
    let f = parse_features("fix-1-0-save | fix | ilse | 31 | release/1.0 | merged | Fix it\nfixture | feature | wen | 2 | main | merged | Add it\n").unwrap();
    assert_eq!(f[0].branch(), "fix/1-0-save");
    assert_eq!(f[1].branch(), "feature/fixture");
}

#[test]
fn features_parse_with_assets_and_descriptions() {
    let f = parse_features(FEATURES_T).unwrap();
    assert_eq!(f.len(), 3);
    assert_eq!((f[0].fate.clone(), f[0].branch()), (Fate::Direct, "chore/first".to_string()));
    assert_eq!(f[1].description, ["Faster now.", "Really."]);
    assert_eq!(
        (f[0].assets[0].path.as_str(), f[0].assets[0].version, f[0].assets[0].message.as_str()),
        ("assets/a.png", 1, "Draw a")
    );
    assert_eq!(f[1].author, "teodor");
    assert_eq!(f[1].branch(), "feature/second");
    assert!(parse_features("x | feature | nobody | 1 | main | merged | T\n").is_err());
    assert!(parse_features("x | feature | ilse | 1 | main | sideways | T\n").is_err());
    assert!(
        parse_features("x | feature | ilse | 1 | main | merged | T\nx | fix | ilse | 2 | main | merged | U\n")
            .unwrap_err()
            .contains("twice")
    );
    assert!(
        parse_features("x | feature | ilse | 1 | main | merged | T\n  later: soon\n").unwrap_err().contains("later")
    );
    assert_eq!(parse_features("x | feature | ilse | 1 | main | unpushed:2 | T\n").unwrap()[0].fate, Fate::Unpushed(2));
}

#[test]
fn headers_and_constants_ride_with_the_next_messaged_step() {
    let p = plans();
    assert_eq!(subjects(&p[0]), ["Add go", "Draw a", "Write the readme"]);
    assert_eq!(
        keys(&p[0].steps[0]),
        ["crates/x/src/lib.rs#header", "crates/x/src/lib.rs#const:SPEED", "crates/x/src/lib.rs#item:go"]
    );
    assert_eq!(p[0].steps[1].edits[0].value, Some(Value::Bytes(stub("assets/a.png", 1))));
    let second = &p[1].steps;
    assert_eq!(second.len(), 1, "no constant of its own, so no review step");
    assert_eq!(keys(&second[0]), ["crates/x/src/lib.rs#header", "crates/x/src/lib.rs#item:go"]);
    assert_eq!(second[0].edits[0].value, Some(Value::Version(2)));
    assert!(p[2].steps.is_empty(), "the conflict branch is built elsewhere");
    assert!(p[1].keys.contains("crates/x/src/lib.rs#item:go"));
}

#[test]
fn a_review_step_retunes_one_of_the_features_constants() {
    let corpus = Corpus::from_sources(&[("t.txt", CORPUS)]).unwrap();
    let messages = Messages::parse(REVIEW).unwrap();
    let mut features = parse_features(FEATURES_T).unwrap();
    features[0].fate = Fate::Merged;
    let reviewed = (0..40).find_map(|seed| {
        let p = plan(&corpus, &features, &messages, &stub, &mut Rng::new(seed)).unwrap();
        (p[0].steps.len() == 4).then_some(p)
    });
    let p = reviewed.expect("some seed gives a review step");
    let last = p[0].steps.last().unwrap();
    let Some(Value::Tuned(1, lit)) = &last.edits[0].value else { panic!("{last:?}") };
    let up = lit.parse::<f32>().unwrap() > 10.0;
    assert_eq!(last.message, format!("Tweak the speed {} after review", if up { "up" } else { "down" }));
}

#[test]
fn a_review_keeps_the_features_direction_and_skips_quoted_and_sizing_constants() {
    let corpus = "#file a.rs\n#header v1 @start\n//! A.\n#const RANGE v1 @start\npub const RANGE: u32 = 400;\n#const RANGE v2 @f\npub const RANGE: u32 = 300;\n#const BELT v1 @f\npub const BELT: u32 = 24;\n#const BUFFER_CAPACITY v1 @f\npub const BUFFER_CAPACITY: u32 = 64;\n#item a v1 @start \"Add a\"\npub fn a() {}\n#item a v2 @f \"Thin the belt to 24 rocks\"\npub fn a() {\n    1;\n}\n";
    let corpus = Corpus::from_sources(&[("t.txt", corpus)]).unwrap();
    let features = parse_features(
        "start | chore | ilse | 1 | main | direct | Start\nf | feature | ilse | 1 | main | merged | F\n",
    )
    .unwrap();
    let messages = Messages::parse(REVIEW).unwrap();
    let mut seen = 0;
    for seed in 0..60 {
        let p = plan(&corpus, &features, &messages, &stub, &mut Rng::new(seed)).unwrap();
        let Some(last) = p[1].steps.get(1) else { continue };
        seen += 1;
        assert_eq!(last.edits[0].key, "a.rs#const:RANGE", "BELT is quoted and BUFFER_CAPACITY a size");
        assert_eq!(last.message, "Tweak the range down after review", "the feature lowered it");
        assert!(matches!(&last.edits[0].value, Some(Value::Tuned(2, lit)) if lit.parse::<u32>().unwrap() < 300));
    }
    assert!(seen > 5, "{seen}");
}

#[test]
fn a_feature_without_steps_is_an_error() {
    let corpus = Corpus::from_sources(&[("t.txt", CORPUS)]).unwrap();
    let features = parse_features("lonely | feature | ilse | 1 | main | merged | Nothing here\n").unwrap();
    let err = plan(&corpus, &features, &Messages::parse("").unwrap(), &stub, &mut Rng::new(1)).unwrap_err();
    assert!(err.contains("lonely"), "{err}");
}

#[test]
fn features_built_elsewhere_plan_no_steps() {
    let features = "tag-v010 | chore | rafe | 4 | main | merged | Tag v0.1.0\n  later: release\nroute-stops | feature | wen | 38 | main | merged | Show the next stop\n  later: unwritten\nhud-polish | feature | kasimir | 39 | main | irebase | Polish the HUD\nfirst | chore | ilse | 1 | main | direct | Start X\n";
    let p = plan_of(CORPUS, features).unwrap();
    let deferred: Vec<(Option<Deferred>, usize)> = p.iter().map(|p| (p.feature.deferred(), p.steps.len())).collect();
    assert_eq!(
        deferred,
        [(Some(Deferred::Release), 0), (Some(Deferred::Unwritten), 0), (Some(Deferred::Special), 0), (None, 2)]
    );
    assert!(p[..3].iter().all(|p| p.keys.is_empty()));
    assert!(
        plan_of(CORPUS, "tag-v020 | chore | rafe | 7 | main | merged | Tag v0.2.0\n").is_err(),
        "an empty feature needs its later: line"
    );
}

#[test]
fn versions_sharing_a_subject_make_one_commit_across_files() {
    let corpus = "#file a.rs\n#header v1 @f\n//! A.\n#item one v1 @f \"Add the pair\"\npub fn one() {}\n#item two v1 @f \"Add two\"\npub fn two() {}\n#file b.md\n#whole v1 @f \"Add the pair\\n\\nWith a body.\"\nb\n";
    let p = plan_of(
        corpus,
        &format!("{F}  asset c.png v1 \"Add the pair\"\n  asset d.png v1 \"Draw d\"\n  asset d.png v2 \"Draw d\"\n"),
    )
    .unwrap();
    assert_eq!(subjects(&p[0]), ["Add the pair", "Draw d", "Add two"]);
    assert_eq!(p[0].steps[0].message, "Add the pair\n\nWith a body.", "the message with a body wins");
    assert_eq!(keys(&p[0].steps[0]), ["a.rs#header", "a.rs#item:one", "b.md", "c.png"]);
    assert_eq!(keys(&p[0].steps[1]), ["d.png"], "one asset path per step, at its last version");
    assert_eq!(p[0].steps[1].edits[0].value, Some(Value::Bytes(stub("d.png", 2))));
}

#[test]
fn a_blocks_versions_keep_their_order_across_steps() {
    // "Second" first appears before "First", but `p` needs v1 before v2.
    let corpus = "#file a.rs\n#header v1 @f\n//! A.\n#item q v1 @f \"Second\"\npub fn q() {}\n#item p v1 @f \"First\"\npub fn p() {}\n#item p v2 @f \"Second\"\npub fn p() {\n    q();\n}\n";
    let p = plan_of(corpus, F).unwrap();
    assert_eq!(subjects(&p[0]), ["First", "Second"]);
    assert_eq!(
        keys(&p[0].steps[0]),
        ["a.rs#header", "a.rs#item:p"],
        "the header rides with the first step in its file"
    );
    // Two blocks whose versions need the steps in opposite orders can't be planned.
    let tangled = "#file a.rs\n#header v1 @f\n//! A.\n#item p v1 @f \"One\"\npub fn p() {}\n#item p v2 @f \"Two\"\npub fn p() {\n    1;\n}\n#item q v1 @f \"Two\"\npub fn q() {}\n#item q v2 @f \"One\"\npub fn q() {\n    1;\n}\n";
    let err = plan_of(tangled, F).unwrap_err();
    assert!(err.contains("feature f") && err.contains("need each other first"), "{err}");
}

#[test]
fn a_step_comes_after_the_items_modules_and_crates_it_uses() {
    let corpus = "#file crates/g/Cargo.toml\n#whole v1 @start \"Add the manifest\"\n[dependencies]\nglam = { workspace = true }\n#whole v2 @f \"Add gilrs\"\n[dependencies]\ngilrs = { workspace = true }\nglam = { workspace = true }\n#file crates/g/src/main.rs\n#header v1 @start\n//! G.\n#header v2 @f\n//! G.\n\nmod pad;\n\nuse gilrs::Gilrs;\nuse pad::Stick;\n#item run v1 @start \"Run\"\nfn run() {}\n#item run v2 @f \"Steer with the stick\"\nfn run() {\n    let _ = Stick::read(Gilrs::new());\n}\n#file crates/g/src/pad.rs\n#header v1 @f\n//! The pad.\n#item Stick v1 @f \"Read the stick\"\npub struct Stick;\n";
    let p = plan_of(corpus, &format!("start | chore | ilse | 1 | main | direct | Start\n{F}")).unwrap();
    assert_eq!(subjects(&p[1]), ["Add gilrs", "Read the stick", "Steer with the stick"]);
    assert_eq!(
        keys(&p[1].steps[1]),
        ["crates/g/src/main.rs#header", "crates/g/src/pad.rs#header", "crates/g/src/pad.rs#item:Stick"]
    );
    assert_eq!(
        p[1].steps[1].edits[0].value,
        Some(Value::Tuned(2, "//! G.\n\nmod pad;\n".into())),
        "`mod pad;` comes with pad.rs, nothing else yet"
    );
    assert_eq!(p[1].steps[2].edits[0].value, Some(Value::Version(2)), "the imports come with their first use");
}

#[test]
fn a_header_adding_several_modules_gains_each_with_its_file() {
    let corpus = "#file src/lib.rs\n#header v1 @start\n//! Lib.\n#header v2 @f\n//! Lib.\n\npub mod body;\npub mod world;\n#file src/body.rs\n#header v1 @f\n//! Bodies.\n#item Body v1 @f \"Add bodies\"\npub struct Body;\n#file src/world.rs\n#header v1 @f\n//! World.\n#item World v1 @f \"Add the world\"\npub struct World;\n";
    let p = plan_of(corpus, &format!("start | chore | ilse | 1 | main | direct | Start\n{F}")).unwrap();
    let lib: Vec<&Option<Value>> = p[1].steps.iter().map(|s| &s.edits[0].value).collect();
    assert_eq!(lib, [&Some(Value::Tuned(2, "//! Lib.\n\npub mod body;\n".into())), &Some(Value::Version(2))]);
}

#[test]
fn a_test_follows_the_step_bringing_what_it_tests() {
    let corpus = "#file a.rs\n#header v1 @f\n//! A.\n#item one v1 @f \"Add one\"\npub fn one() {}\n#item two v1 @f \"Add two\"\npub fn two() {}\n#test one_works v1 @f \"Test one\"\n#[test]\nfn one_works() {\n    one();\n}\n#test two_works v1 @f \"Test two\"\n#[test]\nfn two_works() {\n    two();\n}\n";
    assert_eq!(subjects(&plan_of(corpus, F).unwrap()[0]), ["Add one", "Test one", "Add two", "Test two"]);
}

#[test]
fn messageless_versions_alone_make_one_step_named_by_the_feature() {
    let corpus = "#file a.rs\n#header v1 @start\n//! A.\n#header v2 @doc\n//! A, in metres.\n#item a v1 @start \"Add a\"\npub fn a() {}\n";
    let p = plan_of(corpus, "start | chore | ilse | 1 | main | direct | Start\ndoc | docs | rafe | 1 | main | direct | Write down the units\n").unwrap();
    assert_eq!(subjects(&p[1]), ["Write down the units"]);
    assert_eq!(keys(&p[1].steps[0]), ["a.rs#header"]);
    assert_eq!(p[1].steps[0].edits[0].value, Some(Value::Version(2)));
}

#[test]
fn headers_parse_and_cut_back_to_shape() {
    let h =
        parse_header("//! X.\n\npub mod a;\n\npub use a::{A, B};\nuse crate::b::{self, C as D};\nuse glam::Vec2;\n");
    assert!(matches!(&h[2], Line::Mod { name: "a", .. }));
    assert!(matches!(&h[4], Line::Use { public: true, prefix: "a", names, .. } if names == &["A", "B"]));
    assert!(
        matches!(&h[5], Line::Use { public: false, prefix: "crate::b", names, .. } if names == &["self", "C as D"])
    );
    assert_eq!((bound("crate::b", "self"), bound("crate::b", "C as D")), ("b", "D"));
    assert_eq!(use_line(false, "glam", &["Vec2"]), "use glam::Vec2;");
    assert_eq!(use_line(true, "a", &["A", "B"]), "pub use a::{A, B};");
    assert_eq!(tidy(&lines("\n//! X.\n\n\nuse a::B;\n\n")), "//! X.\n\nuse a::B;\n");
    assert_eq!(module_of("crates/x/src/ship.rs"), Some(("crates/x/src/", "ship")));
    assert_eq!(module_of("crates/x/src/lib.rs"), None);
    assert_eq!(module_paths("crates/g/src/app.rs", "hud"), ["crates/g/src/app/hud.rs", "crates/g/src/app/hud/mod.rs"]);
    assert_eq!(
        deps("[package]\nname = \"x\"\n\n[dependencies]\norbital-core = { workspace = true }\nlog.workspace = true\n"),
        BTreeSet::from(["orbital_core".to_string(), "log".to_string()])
    );
}

#[test]
fn human_names() {
    assert_eq!(human("MAX_CARGO_MASS"), "the max cargo mass");
    assert_eq!(human("G"), "the g");
}

fn real(seed: u64) -> Vec<FeaturePlan> {
    let features = parse_features(FEATURES).unwrap();
    plan(&Corpus::load(), &features, &Messages::load(), &stub, &mut Rng::new(seed)).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_real_features_plan_cleanly() {
    let plans = real(crate::orbital::SEED);
    let mut by_fate: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for p in &plans {
        let f = &p.feature;
        let e = by_fate.entry(format!("{:?}", f.fate)).or_default();
        e.0 += 1;
        e.1 += p.steps.len();
        assert!(!p.steps.is_empty() || f.deferred().is_some(), "{} has no steps", f.slug);
        assert!(p.steps.is_empty() || f.later.is_none(), "{} has content now: drop its later: line", f.slug);
        for s in &p.steps {
            assert!(!s.edits.is_empty(), "{}: {:?} changes nothing", f.slug, s.message);
            subject_ok(subject(&s.message)).unwrap_or_else(|e| panic!("{}: {e}", f.slug));
            let mut ks = BTreeSet::new();
            assert!(s.edits.iter().all(|e| ks.insert(&e.key)), "{}: {:?} sets a key twice", f.slug, s.message);
        }
        // Walking the steps, each block only moves forward through its versions.
        let mut at: BTreeMap<&str, u16> = BTreeMap::new();
        for e in p.steps.iter().flat_map(|s| &s.edits) {
            if let Some(Value::Version(n)) = &e.value
                && !e.key.ends_with("#header")
            {
                let before = at.insert(&e.key, *n);
                assert!(before.is_none_or(|b| b < *n), "{}: {} goes from v{before:?} to v{n}", f.slug, e.key);
            }
        }
    }
    let total: usize = by_fate.values().map(|v| v.1).sum();
    eprintln!("{} features, {total} steps; by fate (features, steps): {by_fate:?}", plans.len());
}

#[test]
fn the_same_seed_plans_the_same_steps() {
    let show = |p: &[FeaturePlan]| format!("{p:?}");
    assert_eq!(show(&real(5)), show(&real(5)));
}

#[test]
fn a_new_feature_leaves_the_others_reviews_alone() {
    let corpus = Corpus::load();
    let messages = Messages::load();
    let features = parse_features(FEATURES).unwrap();
    let mut more = features.clone();
    more.insert(
        3,
        parse_features("extra | feature | ilse | 1 | main | merged | Add an extra\n  later: unwritten\n")
            .unwrap()
            .remove(0),
    );
    let a = plan(&corpus, &features, &messages, &stub, &mut Rng::new(9)).unwrap();
    let b = plan(&corpus, &more, &messages, &stub, &mut Rng::new(9)).unwrap();
    let show = |p: &[FeaturePlan]| {
        p.iter().filter(|p| p.feature.slug != "extra").map(|p| format!("{:?}", p.steps)).collect::<Vec<_>>()
    };
    assert_eq!(show(&a), show(&b));
}

/// Replays every feature's steps on main as it stands when the feature starts (features in
/// milestone order, merged and direct ones landing on main) and checks that
/// each step builds: `mod`s have their files, `use`s resolve, crates are in their manifest and
/// no import goes unused, both between a feature's steps and once it's done (so main builds
/// after every merge).
#[test]
fn every_intermediate_step_resolves() {
    let corpus = Corpus::load();
    let plans = real(crate::orbital::SEED);
    let mut order: Vec<usize> = (0..plans.len()).collect();
    order.sort_by_key(|&i| (plans[i].feature.milestone, i));
    let mut main = Snapshot::default();
    let (mut transient, mut persistent) = (Vec::new(), Vec::new());
    let renders = check::Renders::default();
    for &i in &order {
        let p = &plans[i];
        let f = &p.feature;
        let base = main.clone();
        let before = check::problems(&corpus, &base, &renders, None);
        let mut snap = base;
        let mut per_step = Vec::new();
        for s in &p.steps {
            let touched = snap.apply(&s.edits);
            per_step.push(check::problems(&corpus, &snap, &renders, Some(&touched)));
        }
        let end = per_step.last().cloned().unwrap_or_default();
        for (k, probs) in per_step.iter().enumerate() {
            for prob in probs.difference(&before) {
                if k > 0 && per_step[k - 1].contains(prob) {
                    continue;
                }
                let line =
                    format!("{} [step {}/{} {:?}]: {prob}", f.slug, k + 1, p.steps.len(), subject(&p.steps[k].message));
                if end.contains(prob) { persistent.push(line) } else { transient.push(line) }
            }
        }
        if matches!(f.fate, Fate::Merged | Fate::Direct) {
            main = snap;
        }
    }
    assert!(transient.is_empty(), "steps that don't build ({}):\n  {}", transient.len(), transient.join("\n  "));
    assert!(
        persistent.is_empty(),
        "features that leave main not building ({}):\n  {}",
        persistent.len(),
        persistent.join("\n  ")
    );
}

#[test]
fn the_build_check_finds_missing_modules_crates_items_and_unused_imports() {
    let corpus = "#file crates/orbital-core/Cargo.toml\n#whole v1 @x \"Add the manifest\"\n[dependencies]\nglam = { workspace = true }\n#file crates/orbital-core/src/lib.rs\n#header v1 @x\n//! Core.\n\npub mod a;\npub mod gone;\n\nuse crate::a::{Here, Missing};\nuse glam::Vec2;\nuse serde::Serialize;\n#item f v1 @x \"Add f\"\npub fn f(_: Here, _: Missing, _: Serialize) {}\n#file crates/orbital-core/src/a.rs\n#header v1 @x\n//! A.\n#item Here v1 @x \"Add here\"\npub struct Here;\n#file crates/orbital-core/src/stray.rs\n#header v1 @x\n//! Nobody declares this.\n";
    let corpus = Corpus::from_sources(&[("t.txt", corpus)]).unwrap();
    let mut snap = Snapshot::default();
    for f in &corpus.files {
        for b in &f.blocks {
            snap.apply(&[Edit::set(b.key(&f.path), Value::Version(1))]);
        }
    }
    let found: Vec<String> = check::problems(&corpus, &snap, &check::Renders::default(), None).into_iter().collect();
    assert_eq!(
        found,
        [
            "DEP crates/orbital-core/src/lib.rs: uses serde but crates/orbital-core/Cargo.toml lacks it",
            "MOD crates/orbital-core/src/lib.rs: `mod gone;` without its file",
            "ORPHAN crates/orbital-core/src/stray.rs: no `mod stray;` declares it",
            "UNUSED crates/orbital-core/src/lib.rs: import Vec2 unused",
            "USE crates/orbital-core/src/lib.rs: `use crate::a::{Here, Missing};`: Missing not defined",
        ]
    );
}

use super::check;
use crate::orbital::model::Snapshot;

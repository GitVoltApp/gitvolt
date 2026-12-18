//! A long changelog with only its top section rewritten (this repository's own, and a made-up 20,000-line one): its
//! diff shows and scrolls at once, whatever's still being worked out below.

use super::reference_tests::{first_frames, open_stages, stages};
use crate::md::sample::{changelog, long_changelog};
use std::prelude::v1::test;

/// By hand, in a release build: `cargo nextest run -p gitvolt-gpui --release --run-ignored only bench_changelog_source
/// --no-capture`. Each stage of opening the source diff of each, and its first frames.
#[gpui::test]
#[ignore = "bench: prints times"]
fn bench_changelog_source_diff(cx: &mut gpui::TestAppContext) {
    for (name, (old, new)) in
        [("CHANGELOG.md at 1f09c52f", changelog()), ("a 20,000-line changelog", long_changelog(20_000))]
    {
        println!("=== {name}");
        stages(&old, &new, None);
        open_stages(&old, &new);
        first_frames(cx, &old, &new);
    }
}

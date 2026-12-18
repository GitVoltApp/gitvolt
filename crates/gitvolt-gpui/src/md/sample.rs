//! A long API reference, made up in the shape of a generated one (headings, tables of parameters, examples, lists),
//! for what showing it and its diff takes.

/// A fictional service's reference: `sections` endpoints, each a heading, a paragraph, a table of 20 parameters, an
/// example and, every other one, notes. Those `keep` turns down are left out; `revised` changes a few words in some.
pub(crate) fn reference(sections: usize, keep: impl Fn(usize) -> bool, revised: bool) -> String {
    let mut s = String::from("# Orchard API reference\n\nEvery call takes a [token](#tokens) and answers JSON.\n\n");
    let types = ["string", "integer", "boolean", "string[]", "object"];
    for i in (0..sections).filter(|i| keep(*i)) {
        let limit = if revised && i % 10 == 4 { 60 } else { 40 };
        s += &format!("## `orchard.grove{i}.list`\n\n");
        s += &format!(
            "Lists the groves of a [tenant](#tenants) a page at a time; `cursor` comes from the last page's `next`. \
             At most {limit} calls a minute.\n\n"
        );
        s += "### Parameters\n\n| Name | Type | Required | Default | Description |\n| --- | --- | --- | --- | --- |\n";
        for k in 0..20 {
            let required = if k % 3 == 0 { "Yes" } else { "No" };
            let default = if k % 3 == 0 { "-".to_string() } else { format!("`{}`", k * 10) };
            let more = " Ignored when `include_deleted` is set, and trimmed to 64 characters.".repeat(k % 3);
            s += &format!(
                "| `grove_{k}_label` | `{}` | {required} | {default} | The grove's label, as [the owner set it](#labels).{more} |\n",
                types[k % types.len()]
            );
        }
        s += "\n### Example\n\n```json\n{\n";
        for k in 0..20 {
            s += &format!("  \"grove_{k}_label\": \"north-{i}-{k}\",\n");
        }
        s += "}\n```\n\n";
        if i % 2 == 0 {
            s += "#### Notes\n\n- Pages hold up to `100` groves.\n- A `cursor` past the end answers an empty page.\n";
            s += "- Deleted groves are left out.\n\n";
        }
    }
    s
}

/// This repository's CHANGELOG.md before and after 1f09c52f, which rewrote only its top section: 1,762 lines against
/// 1,701, 116 KB, the same from line 99 (38 in the new one) to the end.
pub(crate) fn changelog() -> (String, String) {
    use std::io::Read;
    let read = |gz: &[u8]| {
        let mut s = String::new();
        flate2::read::GzDecoder::new(gz).read_to_string(&mut s).expect("the fixture");
        s
    };
    let new = read(include_bytes!("../diff/testdata/changelog-1f09c52f.md.gz"));
    let top = read(include_bytes!("../diff/testdata/changelog-1f09c52f-old-top.md.gz"));
    let old = top + &new.split('\n').skip(38).collect::<Vec<_>>().join("\n");
    (old, new)
}

/// A made-up changelog about `lines` long, newest release first, and the same with its top section rewritten as
/// `changelog`'s was: a release's headings and bullets, each a line or two.
pub(crate) fn long_changelog(lines: usize) -> (String, String) {
    let release = |s: &mut String, v: usize| {
        *s += &format!(
            "## [{}.{}.{}] - 2026-{:02}-{:02}\n\n### Added\n\n",
            v / 100,
            v / 10 % 10,
            v % 10,
            v % 12 + 1,
            v % 28 + 1
        );
        for k in 0..4 {
            *s += &format!(
                "- **Orchard view {k}** (#{v}{k}): rows of trees by grove, with their `yield_{k}` and a\n  \
                 [map link](https://orchard.invalid/{v}/{k}) for each. Sorting keeps the last pick.\n"
            );
        }
        *s += "\n### Fixed\n\n";
        for k in 0..3 {
            *s += &format!("- **Grove {k} labels** no longer wrap mid-word in release {v}.\n");
        }
        *s += "\n";
    };
    let mut rest = String::new();
    let mut v = 999;
    while rest.lines().count() < lines {
        release(&mut rest, v);
        v -= 1;
    }
    let head = "# Changelog\n\nAll notable changes to Orchard are listed here, newest first.\n\n";
    let old = format!(
        "{head}## [Unreleased]\n\n### Added\n\n{}\n{rest}",
        "- **Harvest export:** a CSV of the season's picks.\n".repeat(30)
    );
    let new = format!("{head}## [Unreleased]\n\n### Added\n\n- **Harvest export** of the season's picks.\n\n{rest}");
    (old, new)
}

use super::tree::{DiffResult, alike_ends, diff_trees, diff_trees_trimmed};
use super::*;
use crate::md::ast::{Flavor, parse};
use std::prelude::v1::test;

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

/// The diff of two texts; every test's is the same with the documents' alike ends left out of the matching as without.
fn diff(old: &str, new: &str) -> DiffResult {
    let (a, b) = (parse(old, Flavor::Github, true), parse(new, Flavor::Github, true));
    let r = diff_trees(&a, &b, Duration::from_secs(30));
    assert!(!r.gave_up);
    let whole = diff_trees_trimmed(&a, &b, Duration::from_secs(30), false);
    assert!(r.root == whole.root && r.changes == whole.changes, "the alike ends change nothing");
    r
}

/// A long changelog with only its top rewritten: the blocks matched are the few around the change, and the merged
/// document is the one matching them all makes. The long reference, its sections inserted all through, the same.
#[test]
fn a_change_near_the_top_matches_only_the_blocks_around_it() {
    let (old, new) = crate::md::sample::changelog();
    let (a, b) = (parse(&old, Flavor::Github, true), parse(&new, Flavor::Github, true));
    let (head, tail) = alike_ends(&a.root, &b.root);
    let between = b.root.len() - head - tail;
    assert!(head >= 2 && between <= 12 && b.root.len() > 200, "{head} + {between} + {tail} of {}", b.root.len());
    diff(&old, &new);
    let (old, new) = crate::md::sample::long_changelog(2_000);
    diff(&old, &new);
    let (old, new) =
        (crate::md::sample::reference(12, |i| i % 2 == 0, false), crate::md::sample::reference(12, |_| true, true));
    diff(&old, &new);
}

fn shape(nodes: &[Node]) -> String {
    nodes
        .iter()
        .map(|n| match &n.kind {
            Kind::DiffBlock { mark, .. } => format!("{}({})", mark.label(), shape(&n.children)),
            Kind::DiffIns => format!("+[{}]", n.text_of()),
            Kind::DiffDel => format!("-[{}]", n.text_of()),
            Kind::Paragraph => format!("p({})", shape(&n.children)),
            Kind::Text(t) => t.clone(),
            _ => {
                let name = format!("{:?}", n.kind);
                name.split([' ', '(', '{']).next().unwrap_or("").to_string() + &format!("({})", shape(&n.children))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn jsdiff_tokens() {
    assert_eq!(tokens("foo bar, baz"), ["foo", " ", "bar", ",", " ", "baz"]);
    assert_eq!(tokens("  a\t\n"), ["  ", "a", "\t\n"]);
    assert_eq!(tokens("été!"), ["été", "!"]);
}

#[test]
fn the_same_text_has_no_changes() {
    let r = diff("# T\n\npara\n\n- a\n", "# T\n\npara\n\n- a\n");
    assert_eq!(r.changes, 0);
    assert_eq!(r.root.len(), 3);
}

#[test]
fn a_changed_paragraph_marks_its_words() {
    let r = diff("A slow brown fox.\n", "A quick brown fox.\n");
    assert_eq!(r.changes, 1);
    assert_eq!(shape(&r.root), "Changed(p(A  -[slow] +[quick]  brown fox.))");
}

#[test]
fn whitespace_that_does_not_show_is_no_change() {
    assert_eq!(diff("a  b\nc\n", "a b c\n").changes, 0);
}

#[test]
fn added_and_removed_blocks_stand_alone() {
    let r = diff("one\n\ntwo\n", "one\n\nsomething entirely different here now\n");
    assert!(shape(&r.root).contains("Removed("), "{}", shape(&r.root));
    assert!(shape(&r.root).contains("Added("));
    assert_eq!(r.changes, 2);
    let r = diff("", "new\n");
    assert_eq!(shape(&r.root), "Added(p(new))", "an added file");
    let r = diff("old\n", "");
    assert_eq!(shape(&r.root), "Removed(p(old))", "a deleted one");
}

#[test]
fn a_changed_list_marks_its_items_and_keeps_their_numbers() {
    let r = diff("1. a\n2. b is here\n3. c\n", "1. a\n2. b is there\n3. c\n4. d\n");
    let list = &r.root[0];
    assert_eq!(list.children.len(), 4);
    assert_eq!(list.children[1].data().unwrap().diff, Some(Mark::Changed));
    assert_eq!(list.children[3].data().unwrap().diff, Some(Mark::Added));
    assert_eq!(list.children[3].data().unwrap().value, Some(4));
    assert_eq!(r.changes, 2);
}

#[test]
fn a_changed_table_marks_its_rows_and_cells() {
    let r = diff(
        "| a | b |\n|---|---|\n| kept | 1 |\n| changed one | 2 |\n| gone gone | 3 |\n",
        "| a | b |\n|---|---|\n| kept | 1 |\n| changed one | 22 |\n| fresh fresh | 4 |\n",
    );
    let t = &r.root[0];
    let marks: Vec<_> = t.children.iter().map(|x| x.data().and_then(|d| d.diff)).collect();
    assert_eq!(marks[0], None);
    assert_eq!(marks[1], None);
    assert_eq!(marks[2], Some(Mark::Changed));
    assert!(marks[3..].contains(&Some(Mark::Removed)) || marks[3..].contains(&Some(Mark::Changed)));
}

#[test]
fn a_changed_code_block_merges_its_lines_with_marks() {
    let m = code_lines("fn a() {\n  old();\n}", "fn a() {\n  new();\n}", Some(soon())).unwrap();
    assert_eq!(m.value, "fn a() {\n  old();\n  new();\n}");
    assert_eq!(m.marks, " -+ ");
    let words = m.words.unwrap();
    assert_eq!(words.split(';').collect::<Vec<_>>(), ["", "2-5", "2-5", ""]);
}

#[test]
fn crlf_never_shows_as_a_change() {
    let m = code_lines("a\r\nb", "a\nb", Some(soon())).unwrap();
    assert_eq!(m.marks, "  ");
    assert_eq!(m.value, "a\nb");
}

#[test]
fn only_a_fences_info_changing_says_so() {
    let r = diff("```rust a\nx\n```\n", "```rust b\nx\n```\n");
    assert!(
        matches!(&r.root[0].kind, Kind::DiffBlock { mark: Mark::Changed, note: Some(n) } if n == "Code block info changed: a → b"),
        "{:?}",
        r.root[0].kind
    );
    // Another language isn't the same kind of block: it's replaced.
    let r = diff("```rust\nx\n```\n", "```ts\nx\n```\n");
    assert!(matches!(&r.root[0].kind, Kind::DiffBlock { mark: Mark::Removed, .. }));
}

#[test]
fn a_changed_diagram_is_a_pair_of_its_two_sides() {
    let r = diff("```mermaid\ngraph TD\n```\n", "```mermaid\ngraph LR\n```\n");
    assert!(matches!(r.root[0].kind, Kind::DiffPair));
    assert_eq!(r.changes, 1);
}

#[test]
fn a_changed_definition_shows_at_its_uses() {
    let r = diff("[a][r]\n\n[r]: https://old.example\n", "[a][r]\n\n[r]: https://new.example\n");
    assert_eq!(r.changes, 1, "{}", shape(&r.root));
    let s = format!("{:?}", r.root);
    assert!(s.contains("https://old.example") && s.contains("https://new.example"), "{s}");
}

#[test]
fn html_runs_stay_whole() {
    let r = diff("<details>\n\nx\n\n</details>\n", "<details>\n\ny y y y\n\n</details>\n");
    assert_eq!(shape(&r.root).matches("Removed(").count(), 1, "{}", shape(&r.root));
    assert_eq!(shape(&r.root).matches("Added(").count(), 1);
}

#[test]
fn footnotes_diff_by_id() {
    let r = diff("a[^x]\n\n[^x]: Old note.\n", "a[^x]\n\n[^x]: New note.\n");
    assert!(r.changes >= 1, "{}", shape(&r.root));
}

#[test]
fn it_gives_up_past_its_deadline() {
    let r = diff_trees(&parse("a\n", Flavor::Github, true), &parse("b\n", Flavor::Github, true), Duration::ZERO);
    assert!(r.gave_up);
}

#[test]
fn huge_blocks_do_not_word_diff() {
    let (a, b) = ("word ".repeat(5000), "other ".repeat(5000));
    assert_eq!(similarity(&a, &b, soon()).unwrap(), 0.);
}

#[test]
fn hostile_html_in_a_diff_stays_bounded() {
    let (a, b) = ("<div>".repeat(50_000), "<details>".repeat(50_000));
    let started = Instant::now();
    let _ = diff_markdown(&a, &b, Flavor::Github);
    assert!(started.elapsed().as_secs() < 30);
    // Many paragraphs, each like the next, must end at the deadline at the latest.
    let (a, b) = (
        (0..20_000).map(|i| format!("para {i} x\n\n")).collect::<String>(),
        (0..20_000).map(|i| format!("para {i} y\n\n")).collect::<String>(),
    );
    let started = Instant::now();
    let _ = diff_markdown(&a, &b, Flavor::Github);
    assert!(started.elapsed().as_secs() < 30);
}

#[test]
fn split_rows_show_each_side_only_what_it_has() {
    let r = diff("A slow fox.\n\ngone gone gone gone gone\n", "A quick fox.\n\nfresh fresh fresh fresh fresh\n");
    let rows = split_tree(r.root);
    let Kind::SplitRow { mark, .. } = rows[0].kind else { panic!() };
    assert_eq!(mark, Some(Mark::Changed));
    let (old, new) = (shape(&rows[0].children[0].children), shape(&rows[0].children[1].children));
    assert!(old.contains("-[slow]") && !old.contains("quick"), "{old}");
    assert!(new.contains("+[quick]") && !new.contains("slow"), "{new}");
    let empties: Vec<bool> = rows[1..]
        .iter()
        .flat_map(|r| r.children.iter().map(|c| matches!(c.kind, Kind::SplitCell { empty: true, .. })))
        .collect();
    assert!(empties.contains(&true), "a block only one side has leaves the other a placeholder");
}

#[test]
fn a_split_list_is_a_row_an_item_with_marks() {
    let r = diff("- a\n- b\n- c\n", "- a\n- b\n- d is new here now\n");
    let rows = split_tree(r.root);
    assert!(rows.len() >= 2);
    assert!(matches!(rows[0].kind, Kind::SplitRow { joined: true, .. }));
}

#[test]
fn a_table_row_only_one_side_has_keeps_the_rows_level() {
    let r = diff("| a |\n|---|\n| x |\n", "| a |\n|---|\n| x |\n| brand new row |\n");
    let rows = split_tree(r.root);
    let old = &rows[0].children[0].children[0];
    assert!(old.children.last().unwrap().data().unwrap().empty);
}

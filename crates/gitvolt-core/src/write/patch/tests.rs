use super::*;

/// Two hunks of a 30-line file: line 3 `c` → `C` (a -/+ pair), lines 20–21 replaced by one.
const TWO: &str = "diff --git a/f b/f\nindex 1111111..2222222 100644\n--- a/f\n+++ b/f\n\
@@ -1,6 +1,6 @@\n a\n b\n-c\n+C\n d\n e\n f\n\
@@ -17,8 +17,7 @@\n q\n r\n s\n-t\n-u\n+TU\n v\n w\n x\n";

fn lines(old: &[(u32, u32)], new: &[(u32, u32)]) -> StageSelection {
    let r = |v: &[(u32, u32)]| v.iter().map(|&(start, end)| LineRange { start, end }).collect();
    StageSelection::Lines { old: r(old), new: r(new) }
}

fn label(diff: &[u8], sel: &StageSelection) -> String {
    selection_label(diff, sel, Dir::Forward)
}

fn text(p: Option<Vec<u8>>) -> String {
    String::from_utf8(p.expect("a patch")).unwrap()
}

#[test]
fn parse_numbers_each_changed_line() {
    let p = parse(TWO.as_bytes());
    assert_eq!(p.hunks.len(), 2);
    let h = p.hunks[1].summary();
    assert_eq!((h.old_start, h.old_lines, h.new_start, h.new_lines), (17, 8, 17, 7));
    assert_eq!(h.del, [20, 21]);
    assert_eq!(h.add, [20]);
    assert!(!p.binary);
}

#[test]
fn a_hunk_selection_keeps_only_that_hunk() {
    let out = text(partial_patch(TWO.as_bytes(), &StageSelection::Hunks { hunks: vec![1] }, Dir::Forward));
    assert!(out.starts_with("diff --git a/f b/f\n"), "{out}");
    assert!(!out.contains("+C"), "{out}");
    assert!(out.contains("@@ -17,8 +17,7 @@\n q\n r\n s\n-t\n-u\n+TU\n v\n w\n x\n"), "{out}");
}

/// Forward (stage): an unselected `-` becomes context, an unselected `+` is dropped.
#[test]
fn forward_keeps_unpicked_deletions_as_context_and_drops_unpicked_additions() {
    let out = text(partial_patch(TWO.as_bytes(), &lines(&[(20, 20)], &[]), Dir::Forward));
    assert!(out.contains("@@ -17,8 +17,7 @@\n q\n r\n s\n-t\n u\n v\n w\n x\n"), "{out}");
    assert!(!out.contains("@@ -1,"), "a hunk with nothing picked is dropped: {out}");
}

/// Reverse (unstage, discard; applied with -R): an unselected `+` becomes context, an
/// unselected `-` is dropped.
#[test]
fn reverse_keeps_unpicked_additions_as_context_and_drops_unpicked_deletions() {
    let out = text(partial_patch(TWO.as_bytes(), &lines(&[], &[(3, 3)]), Dir::Reverse));
    assert!(out.contains("@@ -1,5 +1,6 @@\n a\n b\n+C\n d\n e\n f\n"), "{out}");
}

#[test]
fn nothing_selected_is_none() {
    assert!(partial_patch(TWO.as_bytes(), &lines(&[(9, 12)], &[(9, 12)]), Dir::Forward).is_none());
    assert!(partial_patch(TWO.as_bytes(), &StageSelection::Hunks { hunks: vec![] }, Dir::Forward).is_none());
}

#[test]
fn the_no_newline_marker_stays_with_its_line() {
    let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n\\ No newline at end of file\n";
    // Stage only "+b": "-b" (no newline) is then picked too, and "+c" dropped.
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(2, 2)]), Dir::Forward));
    assert_eq!(
        out,
        "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+b\n"
    );
    // Stage both: the markers ride along.
    let out = text(partial_patch(diff.as_bytes(), &StageSelection::Hunks { hunks: vec![0] }, Dir::Forward));
    assert!(out.ends_with("-b\n\\ No newline at end of file\n+b\n+c\n\\ No newline at end of file\n"), "{out}");
}

/// Example: `-b⏎̸ +c⏎̸`, staging only `+c`, stages the pair.
#[test]
fn the_no_newline_tie_stages_the_pair() {
    let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n";
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(2, 2)]), Dir::Forward));
    assert!(
        out.ends_with("@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n"),
        "{out}"
    );
    // Staging only "-b": "+c" is dropped, "b" goes (the new side ends at "a").
    let out = text(partial_patch(diff.as_bytes(), &lines(&[(2, 2)], &[]), Dir::Forward));
    assert!(out.ends_with("@@ -1,2 +1,1 @@\n a\n-b\n\\ No newline at end of file\n"), "{out}");
}

/// Appending to a file without a final newline: git shows `-b⏎̸ +b +c`. Staging only `+c`
/// must keep `b`: the tie takes `-b`, and with it the `+b` that re-adds it.
#[test]
fn staging_a_line_appended_after_a_no_newline_end_keeps_that_line() {
    let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n";
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(3, 3)]), Dir::Forward));
    assert!(out.ends_with("@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n"), "{out}");
    // Unstaging only the "-b" side (Reverse): the "+" lines after it can't stay context
    // below a line without a newline, so they're unstaged with it.
    let out = text(partial_patch(diff.as_bytes(), &lines(&[(2, 2)], &[]), Dir::Reverse));
    assert!(out.ends_with("@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n"), "{out}");
    // Unstaging only "+c" needs no tie: "+b" stays as context, "-b" is dropped.
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(3, 3)]), Dir::Reverse));
    assert!(out.ends_with("@@ -1,2 +1,3 @@\n a\n b\n+c\n"), "{out}");
}

/// Unstaging part of a newly added file: the patch can't stay a "new file":
/// its header becomes a modification of the remaining lines.
#[test]
fn a_partial_reverse_of_a_new_file_becomes_a_modification() {
    let diff = "diff --git a/n b/n\nnew file mode 100644\nindex 0000000..3333333\n--- /dev/null\n+++ b/n\n@@ -0,0 +1,3 @@\n+one\n+two\n+three\n";
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(2, 2)]), Dir::Reverse));
    assert_eq!(out, "diff --git a/n b/n\n--- a/n\n+++ b/n\n@@ -1,2 +1,3 @@\n one\n+two\n three\n");
    // Staging part of an untracked file keeps the new-file header: it's still a new file.
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(1, 2)]), Dir::Forward));
    assert!(out.contains("new file mode 100644\n") && out.ends_with("@@ -0,0 +1,2 @@\n+one\n+two\n"), "{out}");
}

#[test]
fn a_partial_forward_of_a_deletion_becomes_a_modification() {
    let diff = "diff --git a/d b/d\ndeleted file mode 100644\nindex 4444444..0000000\n--- a/d\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-one\n-two\n";
    let out = text(partial_patch(diff.as_bytes(), &lines(&[(1, 1)], &[]), Dir::Forward));
    assert_eq!(out, "diff --git a/d b/d\n--- a/d\n+++ b/d\n@@ -1,2 +1,1 @@\n-one\n two\n");
    // The whole deletion keeps its header: git apply removes the file.
    let out = text(partial_patch(diff.as_bytes(), &StageSelection::Hunks { hunks: vec![0] }, Dir::Forward));
    assert!(
        out.contains("deleted file mode 100644\n")
            && out.contains("+++ /dev/null\n")
            && out.ends_with("@@ -1,2 +0,0 @@\n-one\n-two\n"),
        "{out}"
    );
    // Unstaging part of a staged deletion (Reverse): the unpicked "-" is dropped, so the
    // reversed patch re-creates the file with the picked line only.
    let out = text(partial_patch(diff.as_bytes(), &lines(&[(2, 2)], &[]), Dir::Reverse));
    assert!(out.contains("deleted file mode 100644\n") && out.ends_with("@@ -1,1 +0,0 @@\n-two\n"), "{out}");
}

/// A whole new file staged as is, header and all.
#[test]
fn a_whole_new_file_keeps_its_header() {
    let diff = "diff --git a/n b/n\nnew file mode 100755\nindex 0000000..3333333\n--- /dev/null\n+++ b/n\n@@ -0,0 +1,2 @@\n+one\n+two\n";
    assert_eq!(text(partial_patch(diff.as_bytes(), &StageSelection::Hunks { hunks: vec![0] }, Dir::Forward)), diff);
    assert_eq!(text(partial_patch(diff.as_bytes(), &StageSelection::Hunks { hunks: vec![0] }, Dir::Reverse)), diff);
}

/// A rename's header (similarity, rename from/to) rides along untouched.
#[test]
fn a_rename_keeps_its_header() {
    let diff = "diff --git a/old b/new\nsimilarity index 80%\nrename from old\nrename to new\nindex 1111111..2222222 100644\n--- a/old\n+++ b/new\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n";
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(2, 2)]), Dir::Forward));
    assert_eq!(
        out,
        "diff --git a/old b/new\nsimilarity index 80%\nrename from old\nrename to new\nindex 1111111..2222222 100644\n--- a/old\n+++ b/new\n@@ -1,3 +1,4 @@\n a\n b\n+B\n c\n"
    );
}

/// CRLF lines keep their `\r` byte for byte.
#[test]
fn crlf_lines_are_kept_byte_for_byte() {
    let diff = "diff --git a/w b/w\n--- a/w\n+++ b/w\n@@ -1,3 +1,3 @@\n a\r\n-b\r\n+B\r\n c\r\n";
    let out = text(partial_patch(diff.as_bytes(), &lines(&[], &[(2, 2)]), Dir::Forward));
    assert!(out.ends_with("@@ -1,3 +1,4 @@\n a\r\n b\r\n+B\r\n c\r\n"), "{out:?}");
}

/// Adjacent hunks: skipping the first moves the second's new-side start back (Forward), or
/// its old-side start (Reverse); the side the patch applies to keeps git's start.
#[test]
fn adjacent_hunks_get_starts_that_follow_the_kept_ones() {
    // Hunk 0 adds two lines after 3; hunk 1 replaces line 11 (new 13).
    let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,6 +1,8 @@\n 1\n 2\n 3\n+x\n+y\n 4\n 5\n 6\n@@ -8,7 +10,7 @@\n 8\n 9\n 10\n-11\n+ELEVEN\n 12\n 13\n 14\n";
    let out = text(partial_patch(diff.as_bytes(), &StageSelection::Hunks { hunks: vec![1] }, Dir::Forward));
    assert!(out.ends_with("@@ -8,7 +8,7 @@\n 8\n 9\n 10\n-11\n+ELEVEN\n 12\n 13\n 14\n"), "{out}");
    let out = text(partial_patch(diff.as_bytes(), &StageSelection::Hunks { hunks: vec![1] }, Dir::Reverse));
    assert!(out.ends_with("@@ -10,7 +10,7 @@\n 8\n 9\n 10\n-11\n+ELEVEN\n 12\n 13\n 14\n"), "{out}");
    // Only "+y" of hunk 0, then hunk 1 whole: the second's new start counts the one kept line.
    let out = text(partial_patch(diff.as_bytes(), &lines(&[(11, 11)], &[(5, 5), (13, 13)]), Dir::Forward));
    assert!(out.contains("@@ -1,6 +1,7 @@\n 1\n 2\n 3\n+y\n 4\n 5\n 6\n@@ -8,7 +9,7 @@\n"), "{out}");
    // Pure insertion with nothing kept before: an empty old side starts the line before.
    let ins = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,0 +2,2 @@\n+x\n+y\n";
    let out = text(partial_patch(ins.as_bytes(), &lines(&[], &[(3, 3)]), Dir::Reverse));
    assert!(out.ends_with("@@ -2,1 +2,2 @@\n x\n+y\n"), "{out}");
}

/// A line selection that spans context lines and both hunks picks only the changed lines in it.
#[test]
fn a_selection_spanning_context_picks_only_changed_lines() {
    let out = text(partial_patch(TWO.as_bytes(), &lines(&[], &[(1, 25)]), Dir::Forward));
    assert!(out.contains("@@ -1,6 +1,7 @@\n a\n b\n c\n+C\n d\n e\n f\n"), "{out}");
    assert!(out.contains("@@ -17,8 +18,9 @@\n q\n r\n s\n t\n u\n+TU\n v\n w\n x\n"), "{out}");
    assert_eq!(label(TWO.as_bytes(), &lines(&[], &[(1, 25)])), "2 lines");
}

/// `diff.suppressBlankEmpty`: a blank context line comes without its leading space.
#[test]
fn a_bare_blank_context_line_counts() {
    let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n\n-b\n+B\n";
    let p = parse(diff.as_bytes());
    assert_eq!(p.hunks[0].summary().del, [3]);
    let out = text(partial_patch(diff.as_bytes(), &lines(&[(3, 3)], &[(3, 3)]), Dir::Forward));
    assert!(out.ends_with("@@ -1,3 +1,3 @@\n a\n \n-b\n+B\n"), "{out}");
}

#[test]
fn labels_count_hunks_and_changed_lines_only() {
    assert_eq!(label(TWO.as_bytes(), &StageSelection::Hunks { hunks: vec![0] }), "a hunk");
    assert_eq!(label(TWO.as_bytes(), &StageSelection::Hunks { hunks: vec![0, 1] }), "2 hunks");
    assert_eq!(label(TWO.as_bytes(), &lines(&[(1, 30)], &[(1, 30)])), "5 lines", "context lines don't count");
    assert_eq!(label(TWO.as_bytes(), &lines(&[(3, 3)], &[])), "1 line");
}

/// A hunk or line never carries the file's mode change; a new file keeps its mode.
#[test]
fn a_mode_change_never_rides_along() {
    let diff = "diff --git a/m b/m\nold mode 100644\nnew mode 100755\nindex 1111111..2222222\n--- a/m\n+++ b/m\n@@ -1,3 +1,3 @@\n 1\n-2\n+TWO\n 3\n";
    for (sel, dir) in [
        (StageSelection::Hunks { hunks: vec![0] }, Dir::Forward),
        (lines(&[], &[(2, 2)]), Dir::Forward),
        (StageSelection::Hunks { hunks: vec![0] }, Dir::Reverse),
    ] {
        let out = text(partial_patch(diff.as_bytes(), &sel, dir));
        assert!(!out.contains("old mode") && !out.contains("new mode"), "{out}");
        assert!(out.starts_with("diff --git a/m b/m\nindex 1111111..2222222\n--- a/m\n+++ b/m\n@@ -1,3 +1,"), "{out}");
    }
    assert!(!parse(diff.as_bytes()).mode_only());
    let only = "diff --git a/m b/m\nold mode 100644\nnew mode 100755\n";
    assert!(
        parse(only.as_bytes()).mode_only()
            && partial_patch(only.as_bytes(), &StageSelection::Hunks { hunks: vec![0] }, Dir::Forward).is_none()
    );
}

/// A second section (a typechange's add after its delete) is header, not content.
#[test]
fn a_second_section_is_never_read_as_lines() {
    let diff = "diff --git a/f b/f\ndeleted file mode 100644\nindex 1111111..0000000\n--- a/f\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-one\n-two\n\
diff --git a/f b/f\nnew file mode 120000\nindex 0000000..2222222\n--- /dev/null\n+++ b/f\n@@ -0,0 +1 @@\n+target\n\\ No newline at end of file\n";
    let p = parse(diff.as_bytes());
    assert_eq!(p.hunks[0].summary().del, [1, 2], "the next section's header isn't a deleted line");
    assert!(p.hunks[0].summary().add.is_empty());
    assert_eq!(p.hunks[1].summary().add, [1]);
    assert!(p.hunks[1].lines[0].no_eol, "the marker after a hunk's last counted line still attaches");
    assert_eq!(p.refusal(), Some("The file's type changed: stage the whole file"));
    assert!(partial_patch(diff.as_bytes(), &StageSelection::Hunks { hunks: vec![0] }, Dir::Forward).is_none());
}

#[test]
fn symlinks_submodules_and_conflicts_are_refused() {
    let link = "diff --git a/l b/l\nindex 1111111..2222222 120000\n--- a/l\n+++ b/l\n@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n";
    assert_eq!(parse(link.as_bytes()).refusal(), Some("Symlink: stage the whole file"));
    assert!(partial_patch(link.as_bytes(), &lines(&[(1, 1)], &[]), Dir::Forward).is_none());
    let sm = "diff --git a/sm b/sm\nindex 1111111..2222222 160000\n--- a/sm\n+++ b/sm\n@@ -1 +1 @@\n-Subproject commit 1111111\n+Subproject commit 2222222\n";
    assert_eq!(parse(sm.as_bytes()).refusal(), Some("Submodule: stage the whole file"));
    assert_eq!(parse(b"* Unmerged path a.txt\n").refusal(), Some("Resolve the conflict first"));
    let cc = "diff --cc a.txt\nindex 1111111,2222222..0000000\n--- a/a.txt\n+++ b/a.txt\n@@@ -1,1 -1,1 +1,5 @@@\n";
    assert_eq!(parse(cc.as_bytes()).refusal(), Some("Resolve the conflict first"));
    assert_eq!(parse(TWO.as_bytes()).refusal(), None);
}

/// The count is taken after the no-newline tie.
#[test]
fn labels_count_the_lines_the_tie_adds() {
    let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n";
    assert_eq!(selection_label(diff.as_bytes(), &lines(&[], &[(3, 3)]), Dir::Forward), "3 lines");
    assert_eq!(selection_label(diff.as_bytes(), &lines(&[(2, 2)], &[]), Dir::Reverse), "3 lines");
    assert_eq!(selection_label(diff.as_bytes(), &lines(&[], &[(3, 3)]), Dir::Reverse), "1 line");
}

#[test]
fn a_binary_diff_is_marked() {
    let p = parse(b"diff --git a/b.png b/b.png\nindex 1..2 100644\nBinary files a/b.png and b/b.png differ\n");
    assert!(p.binary && p.hunks.is_empty());
}

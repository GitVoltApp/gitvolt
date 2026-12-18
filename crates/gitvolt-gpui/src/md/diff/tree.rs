//! The two trees merged into one (`diffTree.ts`), block by block, with lists, tables, front matter and definitions diffed by their parts.

use super::words::{code_lines_at, inline_diff};
use super::{
    ALIGN_TIMEOUT, Ctx, GaveUp, Op, RefSide, Res, Unit, WORD_DIFF_MAX_CHARS, added_block, align, block, block_key,
    flow_units, mark_refs, old_side, plain_text, removed_block, unit_of, uses_changed_ref,
};
use crate::md::ast::{Flavor, Kind, Mark, Node, Parsed, parse};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

fn diff_flow(old: &[Node], neu: &[Node], c: &mut Ctx) -> Res<Vec<Node>> {
    let ops = align(flow_units(old), flow_units(neu), c)?;
    let mut out = Vec::new();
    for op in ops {
        match op {
            Op::Same(_, n) => out.extend(n.nodes.iter().map(|x| (*x).clone())),
            Op::Added(n) => {
                c.changes += 1;
                out.push(added_block(&n.nodes));
            }
            Op::Removed(o) => {
                c.changes += 1;
                out.push(removed_block(&o.nodes, c));
            }
            Op::Changed(o, n) => {
                if o.nodes.len() != 1 || n.nodes.len() != 1 {
                    c.changes += 2;
                    out.push(removed_block(&o.nodes, c));
                    out.push(added_block(&n.nodes));
                } else {
                    out.extend(changed(o.nodes[0], n.nodes[0], c)?);
                }
            }
        }
    }
    Ok(out)
}

fn replaced(o: &Node, n: &Node, c: &mut Ctx) -> Vec<Node> {
    c.changes += 2;
    vec![removed_block(&[o], c), added_block(&[n])]
}

fn changed(o: &Node, n: &Node, c: &mut Ctx) -> Res<Vec<Node>> {
    match &n.kind {
        Kind::Paragraph | Kind::Heading { .. } => {
            let Some(merged) = inline_diff(&o.children, &n.children, c.deadline)? else { return Ok(replaced(o, n, c)) };
            c.changes += 1;
            let mut copy = n.clone();
            copy.children = mark_refs(merged, c, RefSide::Both);
            Ok(vec![block(Mark::Changed, vec![copy], None)])
        }
        Kind::Code { lang, value, meta } => {
            let Kind::Code { lang: was_lang, value: was_value, meta: was_meta } = &o.kind else {
                return Ok(replaced(o, n, c));
            };
            let mermaid = lang.as_deref() == Some("mermaid");
            if !mermaid && was_value.len().max(value.len()) > WORD_DIFF_MAX_CHARS {
                return Ok(replaced(o, n, c));
            }
            c.changes += 1;
            if mermaid {
                return Ok(vec![Node::with(
                    Kind::DiffPair,
                    vec![block(Mark::Removed, vec![o.clone()], None), block(Mark::Added, vec![n.clone()], None)],
                )]);
            }
            let m = code_lines_at(was_value, value, c.deadline)?;
            let note = if m.marks.contains(['+', '-']) {
                None
            } else if was_lang != lang {
                Some(format!(
                    "Language changed: {} → {}",
                    was_lang.as_deref().unwrap_or("none"),
                    lang.as_deref().unwrap_or("none")
                ))
            } else {
                Some(format!(
                    "Code block info changed: {} → {}",
                    was_meta.as_deref().unwrap_or("none"),
                    meta.as_deref().unwrap_or("none")
                ))
            };
            let mut copy = n.clone();
            copy.kind = Kind::Code { lang: lang.clone(), meta: meta.clone(), value: m.value };
            let d = copy.data_mut();
            d.lines = Some(m.marks);
            d.words = m.words;
            Ok(vec![block(Mark::Changed, vec![copy], note)])
        }
        Kind::Blockquote => {
            let mut copy = n.clone();
            copy.children = diff_flow(&o.children, &n.children, c)?;
            Ok(vec![copy])
        }
        Kind::List { ordered, start } => {
            let before = c.changes;
            let list = diff_list(o, n, c)?;
            let was_start = if let Kind::List { start, .. } = o.kind { start } else { 1 };
            if *ordered && was_start != *start {
                return Ok(noted(list, "Start number changed", before, c));
            }
            Ok(vec![list])
        }
        Kind::Table { .. } if n.data().is_some_and(|d| d.frontmatter.is_some()) => Ok(vec![diff_frontmatter(o, n, c)?]),
        Kind::Table { align: new_align } => {
            let before = c.changes;
            let Some(t) = diff_table(o, n, c)? else { return Ok(replaced(o, n, c)) };
            let was = if let Kind::Table { align } = &o.kind { align.clone() } else { Vec::new() };
            if was != *new_align {
                return Ok(noted(t, "Alignment changed", before, c));
            }
            Ok(vec![t])
        }
        _ => Ok(replaced(o, n, c)),
    }
}

fn noted(node: Node, note: &str, before: usize, c: &mut Ctx) -> Vec<Node> {
    if c.changes != before {
        return vec![node];
    }
    c.changes += 1;
    vec![block(Mark::Changed, vec![node], Some(note.into()))]
}

fn set_item(
    it: &mut Node,
    diff: Option<Mark>,
    value: Option<u64>,
    was: Option<(Option<u64>, Option<bool>, Option<bool>)>,
) {
    if let Some(m) = diff {
        it.data_mut().diff = Some(m);
    }
    if let Some(v) = value {
        it.data_mut().value = Some(v);
    }
    if let Some((old_value, was_checked, now_checked)) = was {
        if old_value.is_some() && old_value != value {
            it.data_mut().old_value = old_value;
        }
        if was_checked != now_checked {
            it.data_mut().old_checked = Some(was_checked);
        }
    }
}

fn checked_of(n: &Node) -> Option<bool> {
    if let Kind::ListItem { checked } = n.kind { checked } else { None }
}

/// Two lists' items lined up in the new list.
fn diff_list(o: &Node, n: &Node, c: &mut Ctx) -> Res<Node> {
    let (ordered, new_start) = if let Kind::List { ordered, start } = n.kind { (ordered, start) } else { (false, 1) };
    let old_start = if let Kind::List { start, .. } = o.kind { start } else { 1 };
    let index_of = |list: &Node, it: &Node| list.children.iter().position(|x| std::ptr::eq(x, it)).unwrap_or(0) as u64;
    let num = |list: &Node, start: u64, it: &Node| ordered.then(|| start + index_of(list, it));
    let ops = align(
        o.children.iter().map(|i| unit_of(vec![i], "listItem")).collect(),
        n.children.iter().map(|i| unit_of(vec![i], "listItem")).collect(),
        c,
    )?;
    let mut items = Vec::with_capacity(ops.len());
    for op in ops {
        match op {
            Op::Same(a, b) => {
                let (was, it) = (a.nodes[0], b.nodes[0]);
                let mut copy = it.clone();
                set_item(
                    &mut copy,
                    None,
                    num(n, new_start, it),
                    Some((num(o, old_start, was), checked_of(was), checked_of(it))),
                );
                items.push(copy);
            }
            Op::Added(b) => {
                c.changes += 1;
                let it = b.nodes[0];
                let mut copy = it.clone();
                set_item(&mut copy, Some(Mark::Added), num(n, new_start, it), None);
                items.push(copy);
            }
            Op::Removed(a) => {
                c.changes += 1;
                let it = a.nodes[0];
                let mut copy = old_side(it, c);
                set_item(&mut copy, Some(Mark::Removed), num(o, old_start, it), None);
                items.push(copy);
            }
            Op::Changed(a, b) => {
                let (was, it) = (a.nodes[0], b.nodes[0]);
                let before = c.changes;
                let kids = diff_flow(&was.children, &it.children, c)?;
                // An item whose content is one changed paragraph carries the mark itself, its paragraph inline.
                let only = kids.len() == 1
                    && matches!(&kids[0].kind, Kind::DiffBlock { mark: Mark::Changed, .. })
                    && kids[0].children.len() == 1
                    && matches!(kids[0].children[0].kind, Kind::Paragraph);
                let mut copy = it.clone();
                let meta = Some((num(o, old_start, was), checked_of(was), checked_of(it)));
                if only {
                    copy.children = kids.into_iter().next().map(|k| k.children).unwrap_or_default();
                    set_item(&mut copy, Some(Mark::Changed), num(n, new_start, it), meta);
                } else {
                    let own = c.changes == before && checked_of(was) != checked_of(it);
                    if own {
                        c.changes += 1;
                    }
                    copy.children = kids;
                    set_item(&mut copy, own.then_some(Mark::Changed), num(n, new_start, it), meta);
                }
                items.push(copy);
            }
        }
    }
    let mut out = n.clone();
    out.children = items;
    Ok(out)
}

fn changed_row(a: Option<&Node>, b: &Node, c: &mut Ctx) -> Res<Node> {
    let mut cells = Vec::with_capacity(b.children.len());
    for (k, cell) in b.children.iter().enumerate() {
        let empty = Vec::new();
        let was = a.and_then(|r| r.children.get(k)).map_or(&empty, |x| &x.children);
        let merged = inline_diff(was, &cell.children, c.deadline)?.unwrap_or_else(|| {
            let mut f = Vec::new();
            if !was.is_empty() {
                f.push(Node::with(Kind::DiffDel, was.clone()));
            }
            if !cell.children.is_empty() {
                f.push(Node::with(Kind::DiffIns, cell.children.clone()));
            }
            f
        });
        let mut copy = cell.clone();
        copy.children = mark_refs(merged, c, RefSide::Both);
        cells.push(copy);
    }
    let mut out = b.clone();
    out.children = cells;
    out.data_mut().diff = Some(Mark::Changed);
    Ok(out)
}

fn marked_row(r: &Node, m: Mark) -> Node {
    let mut copy = r.clone();
    copy.data_mut().diff = Some(m);
    copy
}

fn row_units(rows: &[Node]) -> Vec<Unit<'_>> {
    rows.iter().map(|r| unit_of(vec![r], "tableRow")).collect()
}

fn keyed_rows(rows: &[Node]) -> Vec<Unit<'_>> {
    rows.iter()
        .map(|r| {
            let mut u = unit_of(vec![r], "frontmatterRow");
            u.key = r.children.first().map_or(String::new(), plain_text);
            u
        })
        .collect()
}

fn diff_table(o: &Node, n: &Node, c: &mut Ctx) -> Res<Option<Node>> {
    let Some(nh) = n.children.first() else { return Ok(None) };
    let oh = o.children.first();
    let same_head = oh.is_some_and(|h| block_key(std::slice::from_ref(h)) == block_key(std::slice::from_ref(nh)));
    let head = if !same_head || uses_changed_ref(nh, c) {
        c.changes += 1;
        changed_row(oh, nh, c)?
    } else {
        nh.clone()
    };
    let ops = align(row_units(o.children.get(1..).unwrap_or(&[])), row_units(&n.children[1..]), c)?;
    let mut rows = vec![head];
    for op in ops {
        match op {
            Op::Same(_, b) => rows.push(b.nodes[0].clone()),
            Op::Added(b) => {
                c.changes += 1;
                rows.push(marked_row(b.nodes[0], Mark::Added));
            }
            Op::Removed(a) => {
                c.changes += 1;
                rows.push(marked_row(&old_side(a.nodes[0], c), Mark::Removed));
            }
            Op::Changed(a, b) => {
                c.changes += 1;
                rows.push(changed_row(Some(a.nodes[0]), b.nodes[0], c)?);
            }
        }
    }
    let mut out = n.clone();
    out.children = rows;
    Ok(Some(out))
}

fn diff_frontmatter(o: &Node, n: &Node, c: &mut Ctx) -> Res<Node> {
    let mut rows = Vec::new();
    for op in align(keyed_rows(&o.children), keyed_rows(&n.children), c)? {
        match op {
            Op::Added(b) => {
                c.changes += 1;
                rows.push(marked_row(b.nodes[0], Mark::Added));
            }
            Op::Removed(a) => {
                c.changes += 1;
                rows.push(marked_row(&old_side(a.nodes[0], c), Mark::Removed));
            }
            Op::Same(a, b) | Op::Changed(a, b) => {
                if block_key(std::slice::from_ref(a.nodes[0])) == block_key(std::slice::from_ref(b.nodes[0])) {
                    rows.push(b.nodes[0].clone());
                } else {
                    c.changes += 1;
                    rows.push(changed_row(Some(a.nodes[0]), b.nodes[0], c)?);
                }
            }
        }
    }
    let mut out = n.clone();
    out.children = rows;
    Ok(out)
}

fn notes_in<'a>(nodes: &'a [Node], out: &mut HashMap<&'a str, &'a Node>) {
    for n in nodes {
        if let Kind::FootnoteDefinition { id } = &n.kind {
            out.entry(id).or_insert(n);
        }
        notes_in(&n.children, out);
    }
}

fn cited_in(nodes: &[Node], out: &mut HashSet<String>) {
    for n in nodes {
        if let Kind::FootnoteReference { id } = &n.kind {
            out.insert(id.clone());
        }
        cited_in(&n.children, out);
    }
}

/// The merged document's footnotes, diffed by identifier.
fn diff_definitions(old: &Parsed, neu: &Parsed, merged: &[Node], c: &mut Ctx) -> Res<Vec<Node>> {
    let (mut was, mut now) = (HashMap::new(), HashMap::new());
    notes_in(&old.root, &mut was);
    notes_in(&neu.root, &mut now);
    let mut cited = HashSet::new();
    cited_in(merged, &mut cited);
    let mut out = Vec::new();
    // In the new document's order, then what only the old one has.
    let mut ids: Vec<&str> = Vec::new();
    fn order<'a>(nodes: &'a [Node], ids: &mut Vec<&'a str>) {
        for n in nodes {
            if let Kind::FootnoteDefinition { id } = &n.kind
                && !ids.contains(&id.as_str())
            {
                ids.push(id);
            }
            order(&n.children, ids);
        }
    }
    order(&neu.root, &mut ids);
    for id in &ids {
        let Some(n) = now.get(id).copied() else { continue };
        let o = was.get(id).copied();
        if !cited.contains(*id) {
            out.push(n.clone());
        } else if let Some(o) = o {
            let before = c.changes;
            let kids = diff_flow(&o.children, &n.children, c)?;
            let mut copy = n.clone();
            if c.changes != before {
                copy.children = kids;
            }
            out.push(copy);
        } else {
            c.changes += 1;
            let mut copy = n.clone();
            copy.children = vec![added_block(&n.children.iter().collect::<Vec<_>>())];
            out.push(copy);
        }
    }
    let mut old_ids: Vec<&str> = Vec::new();
    order(&old.root, &mut old_ids);
    for id in old_ids {
        if now.contains_key(id) {
            continue;
        }
        let Some(o) = was.get(id).copied() else { continue };
        if !cited.contains(id) {
            out.push(o.clone());
            continue;
        }
        c.changes += 1;
        let mut copy = o.clone();
        copy.children = vec![removed_block(&o.children.iter().collect::<Vec<_>>(), c)];
        out.push(copy);
    }
    Ok(out)
}

pub(crate) struct DiffResult {
    pub(crate) root: Vec<Node>,
    pub(super) changes: usize,
    pub(crate) gave_up: bool,
}

/// The same block, wherever it is: its kind, data and children alike, its place in the text aside.
fn same_node(a: &Node, b: &Node) -> bool {
    a.kind == b.kind
        && a.data == b.data
        && a.children.len() == b.children.len()
        && a.children.iter().zip(&b.children).all(|(x, y)| same_node(x, y))
}

/// How many top-level blocks the two documents start with alike, and then end with: they'd line up as they are, so
/// only those between are matched, and a change near the top of a long file costs what that change does. An HTML block
/// may open a run the matching takes whole (`flow_units`): the ends stop at one.
pub(super) fn alike_ends(old: &[Node], neu: &[Node]) -> (usize, usize) {
    let alike = |a: &Node, b: &Node| !matches!(a.kind, Kind::Html(_)) && same_node(a, b);
    let head = old.iter().zip(neu).take_while(|(a, b)| alike(a, b)).count();
    let tail = old[head..].iter().rev().zip(neu[head..].iter().rev()).take_while(|(a, b)| alike(a, b)).count();
    (head, tail)
}

/// The blocks both documents have at their ends, as the merged one shows them: footnotes go with the definitions.
fn kept(nodes: &[Node]) -> impl Iterator<Item = Node> + '_ {
    nodes.iter().filter(|n| !matches!(n.kind, Kind::FootnoteDefinition { .. })).cloned()
}

/// The rendered diff's tree.
pub(crate) fn diff_trees(old: &Parsed, neu: &Parsed, timeout: Duration) -> DiffResult {
    diff_trees_trimmed(old, neu, timeout, true)
}

/// `diff_trees`; `trim`: the blocks both start and end with alike are left out of the matching.
pub(super) fn diff_trees_trimmed(old: &Parsed, neu: &Parsed, timeout: Duration, trim: bool) -> DiffResult {
    let deadline = Instant::now() + timeout;
    let mut refs = HashMap::new();
    for (id, was) in &old.links {
        if let Some(now) = neu.links.get(id)
            && now != was
        {
            refs.insert(id.clone(), was.clone());
        }
    }
    let mut c = Ctx { changes: 0, deadline, refs };
    // A kept block that uses a changed link definition shows the change (`align`): none's kept as it is then.
    let (head, tail) = if trim && c.refs.is_empty() { alike_ends(&old.root, &neu.root) } else { (0, 0) };
    let run = |c: &mut Ctx| -> Res<Vec<Node>> {
        let (o, n) = (&old.root[head..old.root.len() - tail], &neu.root[head..neu.root.len() - tail]);
        let mut merged: Vec<Node> = kept(&neu.root[..head]).collect();
        merged.extend(diff_flow(o, n, c)?);
        merged.extend(kept(&neu.root[neu.root.len() - tail..]));
        let notes = diff_definitions(old, neu, &merged, c)?;
        merged.extend(notes);
        Ok(merged)
    };
    match run(&mut c) {
        Ok(root) => DiffResult { root, changes: c.changes, gave_up: false },
        Err(GaveUp) => DiffResult { root: Vec::new(), changes: 0, gave_up: true },
    }
}

/// Both texts parsed, with their front matter (they're files), and diffed.
pub(crate) fn diff_markdown(old: &str, neu: &str, flavor: Flavor) -> DiffResult {
    // Each on a thread: a long file's two parses are most of the time to its first frame.
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| parse(old, flavor, true));
        let b = parse(neu, flavor, true);
        (a.join().unwrap_or_else(|e| std::panic::resume_unwind(e)), b)
    });
    if a.too_large || b.too_large {
        return DiffResult { root: Vec::new(), changes: 0, gave_up: true };
    }
    diff_trees(&a, &b, ALIGN_TIMEOUT)
}

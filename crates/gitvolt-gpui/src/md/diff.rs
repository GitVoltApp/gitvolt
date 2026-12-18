//! The rendered diff (`ui/src/markdown/diff/`): two trees lined up block by block into one document the renderer shows
//! like any other. `blocks.ts` lines them up, `words.ts` marks a changed block's words and lines, `diffTree.ts` merges,
//! `split.ts` makes the side-by-side rows. `similar` stands in for jsdiff; its Myers gives the same changes, a tie aside.

use super::ast::{Kind, Mark, Node};
use similar::{Algorithm, ChangeTag, DiffOp, capture_diff_slices_deadline};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

mod split;
mod tree;
mod words;

pub(crate) use split::split_tree;
pub(crate) use tree::diff_markdown;
#[cfg(test)]
pub(crate) use tree::diff_trees;
pub(crate) use words::code_lines;

/// How far apart, in one gap of removed and added units, two units may still pair.
const PAIR_LOOKAHEAD: usize = 8;
const PAIR_SIMILARITY: f32 = 0.4;
const PAIR_CONTAINMENT: f32 = 0.65;
const CONTAIN_MIN_WORDS: usize = 4;
const SHORT_WORDS: usize = 3;
/// Longer blocks never word-diff: they show as removed and added.
const WORD_DIFF_MAX_CHARS: usize = 10_000;
/// The whole rendered diff gives up after this long: the view falls back to Source.
const ALIGN_TIMEOUT: Duration = Duration::from_millis(1500);
const CODE_WORDS_MAX_CHARS: usize = 1000;

/// Past the diff's one deadline.
#[derive(Debug)]
struct GaveUp;

type Res<T> = Result<T, GaveUp>;

fn left(deadline: Instant) -> Res<Instant> {
    if Instant::now() >= deadline { Err(GaveUp) } else { Ok(deadline) }
}

/// jsdiff's `tokenizeIncludingWhitespace`: word runs, whitespace runs, any other character alone.
fn tokens(s: &str) -> Vec<&str> {
    let is_word = |c: char| matches!(c, 'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '\u{AD}' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2C6}' | '\u{2C8}'..='\u{2D7}' | '\u{2DE}'..='\u{2FF}' | '\u{1E00}'..='\u{1EFF}');
    let mut out = Vec::new();
    let mut start = 0;
    let mut class = 0u8;
    for (i, c) in s.char_indices() {
        let k = if is_word(c) {
            1
        } else if c.is_whitespace() {
            2
        } else {
            3
        };
        if i > start && (k != class || k == 3) {
            out.push(&s[start..i]);
            start = i;
        }
        class = k;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
struct Change<'a> {
    tag: ChangeTag,
    value: std::borrow::Cow<'a, str>,
}

/// `diffWordsWithSpace`.
fn diff_words<'a>(a: &'a str, b: &'a str, deadline: Instant) -> Res<Vec<Change<'a>>> {
    left(deadline)?;
    let (ta, tb) = (tokens(a), tokens(b));
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &ta, &tb, Some(deadline));
    if Instant::now() >= deadline {
        return Err(GaveUp);
    }
    let mut out: Vec<Change<'a>> = Vec::with_capacity(ops.len());
    let (mut pa, mut pb): (Vec<usize>, Vec<usize>) =
        (Vec::with_capacity(ta.len() + 1), Vec::with_capacity(tb.len() + 1));
    let mut at = 0;
    for t in &ta {
        pa.push(at);
        at += t.len();
    }
    pa.push(at);
    at = 0;
    for t in &tb {
        pb.push(at);
        at += t.len();
    }
    pb.push(at);
    let mut push = |tag: ChangeTag, s: &'a str| {
        if !s.is_empty() {
            out.push(Change { tag, value: s.into() });
        }
    };
    for op in &ops {
        match *op {
            DiffOp::Equal { new_index, len, .. } => push(ChangeTag::Equal, &b[pb[new_index]..pb[new_index + len]]),
            DiffOp::Delete { old_index, old_len, .. } => {
                push(ChangeTag::Delete, &a[pa[old_index]..pa[old_index + old_len]])
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                push(ChangeTag::Insert, &b[pb[new_index]..pb[new_index + new_len]])
            }
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                push(ChangeTag::Delete, &a[pa[old_index]..pa[old_index + old_len]]);
                push(ChangeTag::Insert, &b[pb[new_index]..pb[new_index + new_len]]);
            }
        }
    }
    Ok(out)
}

/// The share of the longer text both have in common, word by word; 0 past `WORD_DIFF_MAX_CHARS`.
fn similarity(a: &str, b: &str, deadline: Instant) -> Res<f32> {
    let max = a.len().max(b.len());
    if max == 0 {
        return Ok(1.);
    }
    if max > WORD_DIFF_MAX_CHARS {
        return Ok(0.);
    }
    let common: usize =
        diff_words(a, b, deadline)?.iter().filter(|c| c.tag == ChangeTag::Equal).map(|c| c.value.len()).sum();
    Ok(common as f32 / max as f32)
}

/// The share of the shorter text's words the longer one has, in the same order.
fn containment(a: &str, b: &str, deadline: Instant) -> Res<f32> {
    if a.len().max(b.len()) > WORD_DIFF_MAX_CHARS {
        return Ok(0.);
    }
    let (wa, wb): (Vec<&str>, Vec<&str>) = (a.split_whitespace().collect(), b.split_whitespace().collect());
    let shorter = wa.len().min(wb.len());
    if shorter < CONTAIN_MIN_WORDS {
        return Ok(0.);
    }
    left(deadline)?;
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &wa, &wb, Some(deadline));
    let common: usize = ops.iter().map(|o| if let DiffOp::Equal { len, .. } = o { *len } else { 0 }).sum();
    Ok(common as f32 / shorter as f32)
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// CRLF, or a lone CR, as LF: a file's line endings never show as a change.
fn lf(s: &str) -> String {
    if s.contains('\r') { s.replace("\r\n", "\n").replace('\r', "\n") } else { s.to_string() }
}

/// Structure and text, without positions, heading ids, list tightness or whitespace that doesn't render (web: `blockKey`).
fn canon(n: &Node, out: &mut String) {
    use std::fmt::Write;
    match &n.kind {
        Kind::Text(s) => {
            out.push_str("T:");
            out.push_str(&squash_keep_edges(s));
        }
        Kind::Html(s) => {
            out.push_str("H:");
            out.push_str(&squash(s));
        }
        Kind::Code { lang, meta, value } => {
            let _ = write!(out, "C:{lang:?}:{meta:?}:");
            for l in lf(value).trim_end_matches('\n').split('\n') {
                out.push_str(l.trim_end_matches([' ', '\t']));
                out.push('\n');
            }
        }
        Kind::Link { url, title, reference } => match reference {
            Some(r) => {
                let _ = write!(out, "LR:{r}");
            }
            None => {
                let _ = write!(out, "L:{url}:{title:?}");
            }
        },
        Kind::Image { url, title, alt, reference } => match reference {
            Some(r) => {
                let _ = write!(out, "IR:{r}:{alt}");
            }
            None => {
                let _ = write!(out, "I:{url}:{title:?}:{alt}");
            }
        },
        other => {
            let _ = write!(out, "{other:?}");
        }
    }
    if !n.children.is_empty() {
        out.push('[');
        for c in &n.children {
            canon(c, out);
            out.push(',');
        }
        out.push(']');
    }
}

fn squash_keep_edges(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

fn block_key(nodes: &[Node]) -> String {
    let mut out = String::new();
    for n in nodes {
        canon(n, &mut out);
        out.push(';');
    }
    out
}

fn is_block_parent(k: &Kind) -> bool {
    matches!(
        k,
        Kind::Root
            | Kind::Blockquote
            | Kind::List { .. }
            | Kind::ListItem { .. }
            | Kind::Table { .. }
            | Kind::TableRow
            | Kind::FootnoteDefinition { .. }
            | Kind::DiffBlock { .. }
            | Kind::DiffPair
    )
}

/// A node's text: blocks joined by newlines, inline content run together, images by their alt.
fn plain_text(n: &Node) -> String {
    match &n.kind {
        Kind::Text(s) | Kind::InlineCode(s) | Kind::Html(s) => s.clone(),
        Kind::Code { value, .. } => value.clone(),
        Kind::Reference(r) => r.value.clone(),
        Kind::Image { alt, .. } => alt.clone(),
        k => n.children.iter().map(plain_text).collect::<Vec<_>>().join(if is_block_parent(k) { "\n" } else { "" }),
    }
}

/// One alignable unit: one block, or the run of blocks an HTML block holds open (`<details>` … `</details>`).
#[derive(Clone)]
struct Unit<'a> {
    nodes: Vec<&'a Node>,
    kind: String,
    key: String,
    text: String,
}

enum Op<'a> {
    Same(Unit<'a>, Unit<'a>),
    Removed(Unit<'a>),
    Added(Unit<'a>),
    Changed(Unit<'a>, Unit<'a>),
}

/// The net count of block-level tags a raw HTML node leaves open (web: `htmlDepth`).
pub(super) fn html_depth(value: &str) -> i32 {
    const TAGS: [&str; 10] = ["details", "div", "table", "blockquote", "section", "picture", "ul", "ol", "dl", "p"];
    let b = value.as_bytes();
    let mut d = 0;
    let mut i = 0;
    while let Some(k) = value[i..].find('<') {
        let at = i + k;
        i = at + 1;
        let closing = b.get(at + 1) == Some(&b'/');
        let from = at + 1 + usize::from(closing);
        let end = value[from..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(value.len(), |e| from + e);
        let name = value[from..end].to_ascii_lowercase();
        if !TAGS.contains(&name.as_str()) {
            continue;
        }
        let Some(close) = value[end..].find('>') else { continue };
        let self_closed = value[..end + close].ends_with('/');
        if !self_closed {
            d += if closing { -1 } else { 1 };
        }
    }
    d
}

fn kind_of(n: &Node) -> String {
    match &n.kind {
        Kind::Code { lang, .. } if lang.as_deref() == Some("mermaid") => "mermaid".into(),
        Kind::Code { lang, .. } => format!("code:{}", lang.as_deref().unwrap_or("")),
        Kind::List { ordered, .. } => if *ordered { "ol" } else { "ul" }.into(),
        Kind::Table { align } => {
            if n.data().is_some_and(|d| d.frontmatter.is_some()) {
                "frontmatter".into()
            } else {
                format!("table:{}", align.len())
            }
        }
        Kind::Paragraph => "paragraph".into(),
        Kind::Heading { .. } => "heading".into(),
        Kind::Blockquote => "blockquote".into(),
        Kind::ListItem { .. } => "listItem".into(),
        Kind::TableRow => "tableRow".into(),
        Kind::Html(_) => "html".into(),
        Kind::ThematicBreak => "thematicBreak".into(),
        _ => "other".into(),
    }
}

fn unit_of<'a>(nodes: Vec<&'a Node>, kind: impl Into<String>) -> Unit<'a> {
    let mut key = String::new();
    for n in &nodes {
        canon(n, &mut key);
        key.push(';');
    }
    let text = nodes.iter().map(|n| plain_text(n)).collect::<Vec<_>>().join("\n");
    Unit { nodes, kind: kind.into(), key, text }
}

fn flow_units<'a>(children: &'a [Node]) -> Vec<Unit<'a>> {
    let mut units = Vec::new();
    let mut run: Option<Vec<&'a Node>> = None;
    let mut depth = 0;
    for n in children {
        if matches!(n.kind, Kind::FootnoteDefinition { .. }) {
            continue;
        }
        if let Some(r) = run.as_mut() {
            r.push(n);
            if let Kind::Html(v) = &n.kind {
                depth = (depth + html_depth(v)).max(0);
            }
            if depth == 0 {
                units.push(unit_of(run.take().unwrap_or_default(), "html"));
            }
            continue;
        }
        if let Kind::Html(v) = &n.kind
            && html_depth(v) > 0
        {
            run = Some(vec![n]);
            depth = html_depth(v);
            continue;
        }
        units.push(unit_of(vec![n], kind_of(n)));
    }
    if let Some(r) = run {
        units.push(unit_of(r, "html"));
    }
    units
}

fn words_of(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

fn level(u: &Unit) -> u8 {
    if let Kind::Heading { depth } = u.nodes[0].kind { depth } else { 0 }
}

fn short(a: &Unit, b: &Unit) -> bool {
    if level(a) != level(b) {
        return false;
    }
    let (x, y) = (words_of(&a.text).len(), words_of(&b.text).len());
    (if a.kind == "heading" { x.min(y) } else { x.max(y) }) <= SHORT_WORDS
}

fn loosely_alike(a: &str, b: &str) -> bool {
    let theirs: HashSet<String> = words_of(b).into_iter().collect();
    if words_of(a).iter().any(|w| theirs.contains(w)) {
        return true;
    }
    let (x, y) = (squash(a).to_lowercase(), squash(b).to_lowercase());
    !x.is_empty() && !y.is_empty() && (x.starts_with(&y) || y.starts_with(&x))
}

fn can_pair(a: &Unit, b: &Unit, only: bool, deadline: Instant) -> Res<bool> {
    if a.kind != b.kind || a.nodes.len() != 1 || b.nodes.len() != 1 {
        return Ok(false);
    }
    if matches!(a.kind.as_str(), "ul" | "ol" | "blockquote" | "mermaid" | "frontmatter")
        || a.kind.starts_with("code:")
        || a.kind.starts_with("table:")
    {
        return Ok(true);
    }
    if !matches!(a.kind.as_str(), "paragraph" | "heading" | "listItem" | "tableRow") {
        return Ok(false);
    }
    if only && level(a) == level(b) && (a.kind == "heading" || short(a, b)) {
        return Ok(true);
    }
    if short(a, b) && loosely_alike(&a.text, &b.text) {
        return Ok(true);
    }
    Ok(similarity(&a.text, &b.text, deadline)? >= PAIR_SIMILARITY
        || containment(&a.text, &b.text, deadline)? >= PAIR_CONTAINMENT)
}

/// One gap's removed and added units paired, in order.
fn pair_gap<'a>(old: Vec<Unit<'a>>, neu: Vec<Unit<'a>>, deadline: Instant, out: &mut Vec<Op<'a>>) -> Res<()> {
    let only = old.len() == 1 && neu.len() == 1;
    let (mut oi, mut nj) = (0, 0);
    for r in 0..old.len() {
        let mut k = None;
        for (c, candidate) in neu.iter().enumerate().take(nj + PAIR_LOOKAHEAD).skip(nj) {
            if can_pair(&old[r], candidate, only, deadline)? {
                k = Some(c);
                break;
            }
        }
        let Some(k) = k else { continue };
        while oi < r {
            out.push(Op::Removed(old[oi].clone()));
            oi += 1;
        }
        while nj < k {
            out.push(Op::Added(neu[nj].clone()));
            nj += 1;
        }
        out.push(Op::Changed(old[r].clone(), neu[k].clone()));
        oi = r + 1;
        nj = k + 1;
    }
    while oi < old.len() {
        out.push(Op::Removed(old[oi].clone()));
        oi += 1;
    }
    while nj < neu.len() {
        out.push(Op::Added(neu[nj].clone()));
        nj += 1;
    }
    Ok(())
}

/// Two flows lined up: Myers over the units' keys, each gap's units paired.
fn align<'a>(old: Vec<Unit<'a>>, neu: Vec<Unit<'a>>, c: &Ctx) -> Res<Vec<Op<'a>>> {
    left(c.deadline)?;
    let (ka, kb): (Vec<&str>, Vec<&str>) =
        (old.iter().map(|u| u.key.as_str()).collect(), neu.iter().map(|u| u.key.as_str()).collect());
    let diff = capture_diff_slices_deadline(Algorithm::Myers, &ka, &kb, Some(c.deadline));
    left(c.deadline)?;
    let mut ops = Vec::with_capacity(old.len().max(neu.len()));
    let (mut gap_old, mut gap_new): (Vec<Unit>, Vec<Unit>) = (Vec::new(), Vec::new());
    for op in diff {
        match op {
            DiffOp::Equal { old_index, new_index, len } => {
                pair_gap(std::mem::take(&mut gap_old), std::mem::take(&mut gap_new), c.deadline, &mut ops)?;
                for k in 0..len {
                    ops.push(Op::Same(old[old_index + k].clone(), neu[new_index + k].clone()));
                }
            }
            DiffOp::Delete { old_index, old_len, .. } => {
                gap_old.extend_from_slice(&old[old_index..old_index + old_len])
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                gap_new.extend_from_slice(&neu[new_index..new_index + new_len])
            }
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                gap_old.extend_from_slice(&old[old_index..old_index + old_len]);
                gap_new.extend_from_slice(&neu[new_index..new_index + new_len]);
            }
        }
    }
    pair_gap(gap_old, gap_new, c.deadline, &mut ops)?;
    // A kept unit that uses a changed link definition is changed: its links show the change.
    if !c.refs.is_empty() {
        for op in &mut ops {
            if let Op::Same(a, b) = op
                && b.nodes.iter().any(|n| uses_changed_ref(n, c))
            {
                *op = Op::Changed(a.clone(), b.clone());
            }
        }
    }
    Ok(ops)
}

/// `refs`: the old side's link definitions whose URL or title changed, by label.
struct Ctx {
    changes: usize,
    deadline: Instant,
    refs: HashMap<String, (String, Option<String>)>,
}

fn reference_of(n: &Node) -> Option<&str> {
    match &n.kind {
        Kind::Link { reference: Some(r), .. } | Kind::Image { reference: Some(r), .. } => Some(r),
        _ => None,
    }
}

fn is_changed_ref(n: &Node, c: &Ctx) -> bool {
    reference_of(n).is_some_and(|r| c.refs.contains_key(r))
}

fn uses_changed_ref(n: &Node, c: &Ctx) -> bool {
    is_changed_ref(n, c) || n.children.iter().any(|k| uses_changed_ref(k, c))
}

/// A reference to a changed definition as the old side resolved it.
fn resolved_old(n: &Node, c: &Ctx) -> Node {
    let Some((url, title)) = reference_of(n).and_then(|r| c.refs.get(r)) else { return n.clone() };
    let mut out = n.clone();
    match &mut out.kind {
        Kind::Link { url: u, title: t, reference } | Kind::Image { url: u, title: t, reference, .. } => {
            *u = url.clone();
            *t = title.clone();
            *reference = None;
        }
        _ => {}
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum RefSide {
    Both,
    Old,
    New,
}

fn mark_refs(nodes: Vec<Node>, c: &Ctx, side: RefSide) -> Vec<Node> {
    if c.refs.is_empty() {
        return nodes;
    }
    nodes
        .into_iter()
        .flat_map(|mut n| match n.kind {
            Kind::DiffDel => {
                n.children = mark_refs(std::mem::take(&mut n.children), c, RefSide::Old);
                vec![n]
            }
            Kind::DiffIns => {
                n.children = mark_refs(std::mem::take(&mut n.children), c, RefSide::New);
                vec![n]
            }
            _ if is_changed_ref(&n, c) => match side {
                RefSide::Old => vec![resolved_old(&n, c)],
                RefSide::New => vec![n],
                RefSide::Both => {
                    vec![Node::with(Kind::DiffDel, vec![resolved_old(&n, c)]), Node::with(Kind::DiffIns, vec![n])]
                }
            },
            _ => {
                n.children = mark_refs(std::mem::take(&mut n.children), c, side);
                vec![n]
            }
        })
        .collect()
}

/// A copy of a removed node as the old side shows it: without heading ids, its changed references as they were.
fn old_side(n: &Node, c: &Ctx) -> Node {
    let mut copy = if is_changed_ref(n, c) { resolved_old(n, c) } else { n.clone() };
    if matches!(copy.kind, Kind::Heading { .. })
        && let Some(d) = copy.data.as_mut()
    {
        d.id = None;
    }
    copy.children = n.children.iter().map(|k| old_side(k, c)).collect();
    copy
}

fn block(mark: Mark, nodes: Vec<Node>, note: Option<String>) -> Node {
    Node::with(Kind::DiffBlock { mark, note }, nodes)
}

fn removed_block(nodes: &[&Node], c: &Ctx) -> Node {
    block(Mark::Removed, nodes.iter().map(|n| old_side(n, c)).collect(), None)
}

fn added_block(nodes: &[&Node]) -> Node {
    block(Mark::Added, nodes.iter().map(|n| (*n).clone()).collect(), None)
}

#[cfg(test)]
mod tests;

//! A changed block's words and lines marked, its inline markup kept whole as atoms (`words.ts`).

use super::{
    ALIGN_TIMEOUT, CODE_WORDS_MAX_CHARS, PAIR_SIMILARITY, Res, WORD_DIFF_MAX_CHARS, canon, diff_words, left, lf,
    similarity,
};
use crate::md::ast::{Kind, Node};
use similar::{Algorithm, ChangeTag, DiffOp, capture_diff_slices_deadline};
use std::collections::HashMap;
use std::time::Instant;

const PUA_START: u32 = 0xE000;

const PUA_SIZE: usize = 0x1900;

fn is_atom(n: &Node) -> bool {
    matches!(
        n.kind,
        Kind::InlineCode(_)
            | Kind::Image { .. }
            | Kind::Break
            | Kind::FootnoteReference { .. }
            | Kind::Reference(_)
            | Kind::Html(_)
    ) || (n.children.is_empty()
        && !matches!(n.kind, Kind::Text(_) | Kind::Emphasis | Kind::Strong | Kind::Delete | Kind::Link { .. }))
}

const VOID: [&str; 13] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

/// The net count of elements an inline HTML node leaves open.
fn tag_depth(value: &str) -> i32 {
    let mut d = 0;
    let mut i = 0;
    while let Some(k) = value[i..].find('<') {
        let at = i + k;
        i = at + 1;
        let closing = value.as_bytes().get(at + 1) == Some(&b'/');
        let from = at + 1 + usize::from(closing);
        if !value.as_bytes().get(from).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let end = value[from..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .map_or(value.len(), |e| from + e);
        let name = value[from..end].to_ascii_lowercase();
        let Some(close) = value[end..].find('>') else { continue };
        if !value[..end + close].ends_with('/') && !VOID.contains(&name.as_str()) {
            d += if closing { -1 } else { 1 };
        }
    }
    d
}

/// A token of a word diff: a node, or a run of inline HTML from an opening tag to the one that closes it.
enum InlineItem<'a> {
    One(&'a Node),
    Run(&'a [Node]),
}

fn inline_items(list: &[Node]) -> Vec<InlineItem<'_>> {
    let mut out = Vec::with_capacity(list.len());
    let mut i = 0;
    while i < list.len() {
        let mut end = i;
        if let Kind::Html(v) = &list[i].kind
            && tag_depth(v) > 0
        {
            let mut depth = tag_depth(v);
            for (j, m) in list.iter().enumerate().skip(i + 1) {
                if let Kind::Html(w) = &m.kind {
                    depth += tag_depth(w);
                }
                if depth <= 0 {
                    end = j;
                    break;
                }
            }
        }
        out.push(if end > i { InlineItem::Run(&list[i..=end]) } else { InlineItem::One(&list[i]) });
        i = end + 1;
    }
    out
}

fn atom_key(nodes: &[&Node]) -> String {
    let mut s = String::new();
    for n in nodes {
        canon(n, &mut s);
    }
    s
}

/// The inline content's text, each atom as one private-use character. `None`: it can't be word-diffed.
fn flatten(nodes: &[Node], atoms: &mut HashMap<String, char>, out: &mut String) -> Option<()> {
    for item in inline_items(nodes) {
        match item {
            InlineItem::One(Node { kind: Kind::Text(t), .. }) => {
                if t.chars().any(|c| (0xE000..=0xF8FF).contains(&(c as u32))) {
                    return None;
                }
                out.push_str(t);
            }
            InlineItem::One(n) if !is_atom(n) => flatten(&n.children, atoms, out)?,
            InlineItem::One(n) => out.push(atom_char(&[n], atoms)?),
            InlineItem::Run(run) => {
                let refs: Vec<&Node> = run.iter().collect();
                out.push(atom_char(&refs, atoms)?);
            }
        }
    }
    Some(())
}

fn atom_char(nodes: &[&Node], atoms: &mut HashMap<String, char>) -> Option<char> {
    let key = atom_key(nodes);
    if let Some(c) = atoms.get(&key) {
        return Some(*c);
    }
    if atoms.len() >= PUA_SIZE {
        return None;
    }
    let c = char::from_u32(PUA_START + atoms.len() as u32)?;
    atoms.insert(key, c);
    Some(c)
}

/// The part of `nodes` over flattened byte offsets `[start, end)`.
fn slice_inline(nodes: &[Node], start: usize, end: usize) -> Vec<Node> {
    fn walk(list: &[Node], start: usize, end: usize, pos: &mut usize, into: &mut Vec<Node>) {
        for item in inline_items(list) {
            if *pos >= end {
                break;
            }
            match item {
                InlineItem::One(Node { kind: Kind::Text(t), .. }) => {
                    let (s, e) = (start.max(*pos), end.min(*pos + t.len()));
                    if e > s {
                        into.push(Node::text(&t[s - *pos..e - *pos]));
                    }
                    *pos += t.len();
                }
                InlineItem::One(n) if !is_atom(n) => {
                    let mut kids = Vec::new();
                    walk(&n.children, start, end, pos, &mut kids);
                    if !kids.is_empty() {
                        let mut copy = Node::new(n.kind.clone());
                        copy.data = n.data.clone();
                        copy.children = kids;
                        into.push(copy);
                    }
                }
                InlineItem::One(n) => {
                    if *pos >= start {
                        into.push(n.clone());
                    }
                    *pos += '\u{e000}'.len_utf8();
                }
                InlineItem::Run(run) => {
                    if *pos >= start {
                        into.extend(run.iter().cloned());
                    }
                    *pos += '\u{e000}'.len_utf8();
                }
            }
        }
    }
    let mut into = Vec::new();
    let mut pos = 0;
    walk(nodes, start, end, &mut pos, &mut into);
    into
}

/// A changed block's inline content with its word-level changes. `None`: it can't be word-diffed.
pub(super) fn inline_diff(old: &[Node], neu: &[Node], deadline: Instant) -> Res<Option<Vec<Node>>> {
    let mut atoms = HashMap::new();
    let (mut a, mut b) = (String::new(), String::new());
    if flatten(old, &mut atoms, &mut a).is_none()
        || flatten(neu, &mut atoms, &mut b).is_none()
        || a.len().max(b.len()) > WORD_DIFF_MAX_CHARS
    {
        return Ok(None);
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    for c in diff_words(&a, &b, deadline)? {
        let n = c.value.len();
        let blank = c.value.trim().is_empty();
        match c.tag {
            ChangeTag::Delete => {
                if !blank {
                    out.push(Node::with(Kind::DiffDel, slice_inline(old, i, i + n)));
                }
                i += n;
            }
            ChangeTag::Insert => {
                if blank {
                    out.extend(slice_inline(neu, j, j + n));
                } else {
                    out.push(Node::with(Kind::DiffIns, slice_inline(neu, j, j + n)));
                }
                j += n;
            }
            ChangeTag::Equal => {
                out.extend(slice_inline(neu, j, j + n));
                i += n;
                j += n;
            }
        }
    }
    Ok(Some(out))
}

fn pair_lines(old: &[&str], neu: &[&str], deadline: Instant) -> Res<Vec<(usize, usize)>> {
    if old.len() == neu.len() {
        return Ok((0..old.len()).map(|i| (i, i)).collect());
    }
    let mut pairs = Vec::new();
    let mut next = 0;
    for (i, o) in old.iter().enumerate() {
        if next >= neu.len() {
            break;
        }
        for (j, n) in neu.iter().enumerate().skip(next) {
            if similarity(o, n, deadline)? >= PAIR_SIMILARITY {
                pairs.push((i, j));
                next = j + 1;
                break;
            }
        }
    }
    Ok(pairs)
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// The changed words of a paired removed and added line, as `start-end` UTF-16 ranges on each.
fn line_words(a: &str, b: &str, deadline: Instant) -> Res<Option<(String, String)>> {
    if a.len().max(b.len()) > CODE_WORDS_MAX_CHARS {
        return Ok(None);
    }
    let (mut old, mut neu): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    let mut common = false;
    for c in diff_words(a, b, deadline)? {
        let n = utf16_len(&c.value);
        let blank = c.value.trim().is_empty();
        match c.tag {
            ChangeTag::Delete => {
                if !blank {
                    old.push(format!("{i}-{}", i + n));
                }
                i += n;
            }
            ChangeTag::Insert => {
                if !blank {
                    neu.push(format!("{j}-{}", j + n));
                }
                j += n;
            }
            ChangeTag::Equal => {
                common |= !blank;
                i += n;
                j += n;
            }
        }
    }
    Ok(common.then(|| (old.join(","), neu.join(","))))
}

#[derive(Default, Debug, Clone, PartialEq)]
pub(crate) struct CodeLines {
    pub(crate) value: String,
    pub(crate) marks: String,
    pub(crate) words: Option<String>,
}

pub(super) fn code_lines_at(old: &str, neu: &str, deadline: Instant) -> Res<CodeLines> {
    let ended = |s: &str| if s.is_empty() { String::new() } else { format!("{}\n", lf(s)) };
    let (a, b) = (ended(old), ended(neu));
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.split_inclusive('\n').collect(), b.split_inclusive('\n').collect());
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &la, &lb, Some(deadline));
    left(deadline)?;
    let mut marks = String::new();
    let mut value: Vec<String> = Vec::new();
    for op in ops {
        let mut add = |list: &[&str], m: char| {
            for l in list {
                value.push(l.strip_suffix('\n').unwrap_or(l).to_string());
                marks.push(m);
            }
        };
        match op {
            DiffOp::Equal { new_index, len, .. } => add(&lb[new_index..new_index + len], ' '),
            DiffOp::Delete { old_index, old_len, .. } => add(&la[old_index..old_index + old_len], '-'),
            DiffOp::Insert { new_index, new_len, .. } => add(&lb[new_index..new_index + new_len], '+'),
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                add(&la[old_index..old_index + old_len], '-');
                add(&lb[new_index..new_index + new_len], '+');
            }
        }
    }
    let mut words = vec![String::new(); value.len()];
    let mut any = false;
    let m = marks.as_bytes();
    let mut i = 0;
    while i < m.len() {
        if m[i] != b'-' {
            i += 1;
            continue;
        }
        let r0 = i;
        while i < m.len() && m[i] == b'-' {
            i += 1;
        }
        let a0 = i;
        while i < m.len() && m[i] == b'+' {
            i += 1;
        }
        let a1 = i;
        if a1 == a0 {
            continue;
        }
        let (ro, ad): (Vec<&str>, Vec<&str>) =
            (value[r0..a0].iter().map(String::as_str).collect(), value[a0..a1].iter().map(String::as_str).collect());
        for (x, y) in pair_lines(&ro, &ad, deadline)? {
            if let Some((w_old, w_new)) = line_words(ro[x], ad[y], deadline)? {
                any |= !w_old.is_empty() || !w_new.is_empty();
                words[r0 + x] = w_old;
                words[a0 + y] = w_new;
            }
        }
    }
    Ok(CodeLines { value: value.join("\n"), marks, words: any.then(|| words.join(";")) })
}

/// A changed code block's lines, old and new merged in order, with one mark per line. `None`: past `deadline`.
pub(crate) fn code_lines(old: &str, neu: &str, deadline: Option<Instant>) -> Option<CodeLines> {
    code_lines_at(old, neu, deadline.unwrap_or_else(|| Instant::now() + ALIGN_TIMEOUT)).ok()
}

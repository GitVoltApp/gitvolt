//! The merged tree as side-by-side rows, each side keeping only its own changes (`split.ts`).

use super::html_depth;
use crate::md::ast::{Kind, Mark, Node};

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Old,
    New,
}

fn has_marks(n: &Node) -> bool {
    matches!(n.kind, Kind::DiffBlock { .. } | Kind::DiffPair | Kind::DiffIns | Kind::DiffDel)
        || (matches!(n.kind, Kind::ListItem { .. } | Kind::TableRow) && n.data().is_some_and(|d| d.diff.is_some()))
        || n.children.iter().any(has_marks)
}

fn kids_of(n: &Node, side: Side) -> Vec<Node> {
    n.children.iter().flat_map(|c| sided(c, side)).collect()
}

fn with_kids(n: &Node, side: Side) -> Node {
    let mut copy = Node::new(n.kind.clone());
    copy.pos = n.pos;
    copy.data = n.data.clone();
    copy.children = kids_of(n, side);
    copy
}

/// A merged node as one side shows it.
fn sided(n: &Node, side: Side) -> Vec<Node> {
    let other = if side == Side::Old { Mark::Added } else { Mark::Removed };
    match &n.kind {
        Kind::DiffBlock { mark, .. } => {
            if *mark == other {
                Vec::new()
            } else {
                vec![with_kids(n, side)]
            }
        }
        Kind::DiffPair => n.children.get(usize::from(side == Side::New)).map_or(Vec::new(), |h| sided(h, side)),
        Kind::DiffIns if side == Side::Old => Vec::new(),
        Kind::DiffDel if side == Side::New => Vec::new(),
        Kind::ListItem { .. } => {
            if n.data().and_then(|d| d.diff) == Some(other) {
                return Vec::new();
            }
            let mut item = with_kids(n, side);
            if side == Side::Old
                && let Some(d) = n.data().cloned()
            {
                if let Some(checked) = d.old_checked {
                    item.kind = Kind::ListItem { checked };
                }
                if let Some(v) = d.old_value {
                    item.data_mut().value = Some(v);
                }
            }
            vec![item]
        }
        Kind::TableRow => {
            if n.data().and_then(|d| d.diff) == Some(other) {
                let mut row = Node::with(
                    Kind::TableRow,
                    n.children.iter().map(|_| Node::with(Kind::TableCell, vec![Node::text("\u{a0}")])).collect(),
                );
                row.data_mut().empty = true;
                vec![row]
            } else {
                vec![with_kids(n, side)]
            }
        }
        Kind::Code { lang, meta, value } => {
            let Some(marks) = n.data().and_then(|d| d.lines.clone()) else { return vec![n.clone()] };
            let drop = if side == Side::Old { b'+' } else { b'-' };
            let keep: Vec<bool> =
                value.split('\n').enumerate().map(|(i, _)| marks.as_bytes().get(i) != Some(&drop)).collect();
            let lines: Vec<&str> = value.split('\n').zip(&keep).filter(|(_, k)| **k).map(|(l, _)| l).collect();
            let words = n
                .data()
                .and_then(|d| d.words.as_ref())
                .map(|w| w.split(';').zip(&keep).filter(|(_, k)| **k).map(|(x, _)| x).collect::<Vec<_>>().join(";"));
            let mut code = n.clone();
            code.kind = Kind::Code { lang: lang.clone(), meta: meta.clone(), value: lines.join("\n") };
            let d = code.data_mut();
            d.lines = Some(marks.bytes().zip(&keep).filter(|(_, k)| **k).map(|(m, _)| m as char).collect());
            d.words = words;
            vec![code]
        }
        Kind::Heading { .. } => {
            let mut h = with_kids(n, side);
            if side == Side::Old
                && let Some(d) = h.data.as_mut()
            {
                d.id = None;
            }
            vec![h]
        }
        _ => {
            if n.children.is_empty() {
                vec![n.clone()]
            } else {
                vec![with_kids(n, side)]
            }
        }
    }
}

fn side_of(nodes: &[Node], side: Side) -> Vec<Node> {
    nodes.iter().flat_map(|n| sided(n, side)).collect()
}

struct Row {
    mark: Option<Mark>,
    old: Option<Vec<Node>>,
    neu: Option<Vec<Node>>,
    joined: bool,
}

fn row_for(nodes: Vec<Node>) -> Row {
    if nodes.iter().any(has_marks) {
        Row {
            mark: Some(Mark::Changed),
            old: Some(side_of(&nodes, Side::Old)),
            neu: Some(side_of(&nodes, Side::New)),
            joined: false,
        }
    } else {
        Row { mark: None, old: Some(side_of(&nodes, Side::Old)), neu: Some(nodes), joined: false }
    }
}

fn within(rows: Vec<Row>, shell: impl Fn(Vec<Node>) -> Node) -> Vec<Row> {
    let last = rows.len().saturating_sub(1);
    rows.into_iter()
        .enumerate()
        .map(|(i, r)| Row {
            mark: r.mark,
            old: r.old.map(|o| vec![shell(o)]),
            neu: r.neu.map(|o| vec![shell(o)]),
            joined: i < last,
        })
        .collect()
}

fn list_rows(list: &Node) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut run: Vec<Node> = Vec::new();
    for it in &list.children {
        if !has_marks(it) {
            run.push(it.clone());
            continue;
        }
        if !run.is_empty() {
            rows.push(row_for(std::mem::take(&mut run)));
        }
        match it.data().and_then(|d| d.diff) {
            Some(Mark::Added) => {
                rows.push(Row { mark: Some(Mark::Added), old: None, neu: Some(vec![it.clone()]), joined: false })
            }
            Some(Mark::Removed) => rows.push(Row {
                mark: Some(Mark::Removed),
                old: Some(side_of(std::slice::from_ref(it), Side::Old)),
                neu: None,
                joined: false,
            }),
            _ => rows.push(row_for(vec![it.clone()])),
        }
    }
    if !run.is_empty() {
        rows.push(row_for(run));
    }
    within(rows, |items| {
        let mut copy = Node::new(list.kind.clone());
        copy.children = items;
        copy
    })
}

fn node_rows(n: &Node) -> Vec<Row> {
    match &n.kind {
        Kind::DiffBlock { mark: Mark::Added, .. } => {
            vec![Row { mark: Some(Mark::Added), old: None, neu: Some(vec![n.clone()]), joined: false }]
        }
        Kind::DiffBlock { mark: Mark::Removed, .. } => vec![Row {
            mark: Some(Mark::Removed),
            old: Some(side_of(std::slice::from_ref(n), Side::Old)),
            neu: None,
            joined: false,
        }],
        Kind::DiffBlock { .. } => vec![row_for(vec![n.clone()])],
        Kind::DiffPair => vec![Row {
            mark: Some(Mark::Changed),
            old: n.children.first().map(|h| vec![h.clone()]),
            neu: n.children.get(1).map(|h| vec![h.clone()]),
            joined: false,
        }],
        Kind::List { .. } if has_marks(n) => list_rows(n),
        Kind::Blockquote if has_marks(n) => within(flow_rows(&n.children), |children| {
            let mut copy = Node::new(Kind::Blockquote);
            copy.children = children;
            copy
        }),
        _ => vec![row_for(vec![n.clone()])],
    }
}

fn flow_rows(flow: &[Node]) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < flow.len() {
        let n = &flow[i];
        if let Kind::Html(v) = &n.kind
            && html_depth(v) > 0
        {
            let mut run = vec![n.clone()];
            let mut depth = html_depth(v);
            while depth > 0 && i + 1 < flow.len() {
                i += 1;
                run.push(flow[i].clone());
                if let Kind::Html(w) = &flow[i].kind {
                    depth = (depth + html_depth(w)).max(0);
                }
            }
            rows.push(row_for(run));
        } else {
            rows.extend(node_rows(n));
        }
        i += 1;
    }
    rows
}

fn cell(old: bool, nodes: Option<Vec<Node>>) -> Node {
    match nodes {
        Some(n) => Node::with(Kind::SplitCell { old, empty: false }, n),
        None => Node::new(Kind::SplitCell { old, empty: true }),
    }
}

/// The split view of a rendered diff: rows of the old side's cell and the new side's; footnotes follow the rows.
pub(crate) fn split_tree(root: Vec<Node>) -> Vec<Node> {
    let (defs, flow): (Vec<Node>, Vec<Node>) =
        root.into_iter().partition(|n| matches!(n.kind, Kind::FootnoteDefinition { .. }));
    let mut out: Vec<Node> = flow_rows(&flow)
        .into_iter()
        .map(|r| {
            Node::with(Kind::SplitRow { mark: r.mark, joined: r.joined }, vec![cell(true, r.old), cell(false, r.neu)])
        })
        .collect();
    out.extend(defs);
    out
}

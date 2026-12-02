//! Where a dragged tab would drop (`useTabDrag.ts`): the steps past each tab and chip, a gap or onto a tab.

use super::{HYSTERESIS, ONTO_EDGE, ZONE, ZONE_MAX};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Kind {
    Tab(Option<String>),
    Chip(String),
    /// A collapsed group: passed whole, never entered.
    Block,
}

#[derive(Debug, Clone)]
pub(super) struct DragBox {
    pub(super) kind: Kind,
    pub(super) left: f32,
    pub(super) width: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum TabDrop {
    Gap { gap: usize, group: Option<String> },
    Onto(usize),
}

#[derive(Debug, Clone)]
struct Step {
    x: f32,
    drop: TabDrop,
}

struct Steps {
    right: Vec<Step>,
    left: Vec<Step>,
    zone: f32,
    edges: Vec<(TabDrop, bool)>,
}

fn is_tab_of(others: &[(DragBox, usize)], j: usize, g: &str) -> bool {
    others.get(j).is_some_and(|(o, _)| matches!(&o.kind, Kind::Tab(Some(x)) if x == g))
}

/// A slot at a group's edge: its first (after its chip) or its last, or the one just outside it.
fn at_edge(others: &[(DragBox, usize)], d: &TabDrop) -> bool {
    let TabDrop::Gap { gap, group } = d else { return false };
    let prev = gap.checked_sub(1).and_then(|p| others.get(p));
    if let Some(g) = group {
        return prev.is_some_and(|(p, _)| matches!(&p.kind, Kind::Chip(c) if c == g)) || !is_tab_of(others, *gap, g);
    }
    prev.is_some_and(|(p, _)| matches!(&p.kind, Kind::Tab(Some(_))))
        || others.get(*gap).is_some_and(|(n, _)| matches!(n.kind, Kind::Chip(_)))
}

fn tab_steps(items: &[DragBox], from: usize) -> Steps {
    let dragged = &items[from];
    let w = dragged.width;
    let own = if let Kind::Tab(g) = &dragged.kind { g.clone() } else { None };
    let others: Vec<(DragBox, usize)> = items
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != from)
        .map(|(i, b)| (DragBox { left: if i > from { b.left - w } else { b.left }, ..b.clone() }, i))
        .collect();
    let zone = (ZONE * w).min(ZONE_MAX);
    let min_of = |d: &TabDrop| if at_edge(&others, d) { zone } else { 2. * HYSTERESIS };
    let rest_min = if at_edge(&others, &TabDrop::Gap { gap: from, group: own.clone() }) { zone } else { 0. };

    let mut right = Vec::new();
    let mut last_x = dragged.left;
    let mut min = rest_min;
    let mut k = from;
    let mut grp = own.clone();
    macro_rules! push_right {
        ($x:expr, $d:expr) => {{
            let d: TabDrop = $d;
            last_x = ($x as f32).max(last_x + min);
            min = min_of(&d);
            right.push(Step { x: last_x, drop: d });
        }};
    }
    loop {
        if let Some(g) = grp.clone()
            && !is_tab_of(&others, k, &g)
        {
            let Some((last, _)) = k.checked_sub(1).and_then(|p| others.get(p)) else { break };
            push_right!(last.left + last.width, TabDrop::Gap { gap: k, group: None });
            grp = None;
            continue;
        }
        let Some((next, index)) = others.get(k) else { break };
        match &next.kind {
            Kind::Tab(None) => {
                push_right!(next.left + next.width * ONTO_EDGE, TabDrop::Onto(*index));
                push_right!(next.left + next.width * (1. - ONTO_EDGE), TabDrop::Gap { gap: k + 1, group: None });
            }
            kind => {
                grp = match kind {
                    Kind::Block => None,
                    Kind::Chip(g) => Some(g.clone()),
                    Kind::Tab(g) => g.clone(),
                };
                push_right!(next.left + next.width / 2., TabDrop::Gap { gap: k + 1, group: grp.clone() });
            }
        }
        k += 1;
    }

    let mut left = Vec::new();
    let mut last_x = dragged.left;
    let mut min = rest_min;
    let mut k = from;
    let mut grp = own;
    macro_rules! push_left {
        ($x:expr, $d:expr) => {{
            let d: TabDrop = $d;
            last_x = ($x as f32).min(last_x - min);
            min = min_of(&d);
            left.push(Step { x: last_x, drop: d });
        }};
    }
    while let Some((prev, index)) = k.checked_sub(1).and_then(|p| others.get(p)) {
        if let Kind::Tab(Some(g)) = &prev.kind
            && Some(g) != grp.as_ref()
        {
            grp = Some(g.clone());
            push_left!(prev.left + prev.width * (1. - ONTO_EDGE), TabDrop::Gap { gap: k, group: grp.clone() });
            continue;
        }
        match &prev.kind {
            Kind::Chip(g) if Some(g) == grp.as_ref() => {
                grp = None;
                push_left!(prev.left, TabDrop::Gap { gap: k - 1, group: None });
            }
            Kind::Tab(None) => {
                push_left!(prev.left + prev.width * (1. - ONTO_EDGE), TabDrop::Onto(*index));
                push_left!(prev.left + prev.width * ONTO_EDGE, TabDrop::Gap { gap: k - 1, group: None });
            }
            kind => {
                if !matches!(kind, Kind::Tab(_)) {
                    grp = None;
                }
                push_left!(prev.left + prev.width / 2., TabDrop::Gap { gap: k - 1, group: grp.clone() });
            }
        }
        k -= 1;
    }
    let edges = right.iter().chain(left.iter()).map(|s| (s.drop.clone(), at_edge(&others, &s.drop))).collect();
    Steps { right, left, zone, edges }
}

/// Where a tab dragged from `items[from]` by `dx` lands; `held`, where it was previewed last, stays until `dx` is `HYSTERESIS` past its zone.
pub(super) fn tab_drop_at(items: &[DragBox], from: usize, dx: f32, held: Option<&TabDrop>) -> TabDrop {
    let steps = tab_steps(items, from);
    let b = &items[from];
    let own = if let Kind::Tab(g) = &b.kind { g.clone() } else { None };
    let at = |d: f32| {
        let x = b.left + d;
        let mut drop = TabDrop::Gap { gap: from, group: own.clone() };
        if d > 0. {
            for s in &steps.right {
                if x > s.x {
                    drop = s.drop.clone();
                } else {
                    break;
                }
            }
        }
        if d < 0. {
            for s in &steps.left {
                if x < s.x {
                    drop = s.drop.clone();
                } else {
                    break;
                }
            }
        }
        drop
    };
    let drop = at(dx);
    let Some(held) = held.filter(|h| **h != drop) else { return drop };
    if at(dx - HYSTERESIS) == *held || at(dx + HYSTERESIS) == *held { held.clone() } else { drop }
}

/// How far a tab dragged from `items[from]` can go.
pub(super) fn tab_drag_range(items: &[DragBox], from: usize, strip_left: f32, strip_right: f32) -> (f32, f32) {
    let steps = tab_steps(items, from);
    let b = &items[from];
    let reach = |s: &Step| if steps.edges.iter().any(|(d, e)| *d == s.drop && *e) { steps.zone / 2. } else { 1. };
    let lo = strip_left.min(steps.left.last().map_or(f32::INFINITY, |l| l.x - reach(l))) - b.left;
    let hi = (strip_right - b.width).max(steps.right.last().map_or(f32::NEG_INFINITY, |r| r.x + reach(r))) - b.left;
    (lo.min(0.), hi.max(0.))
}

/// A unit moving as a block among others passes each at its midpoint, by its leading edge.
pub(super) fn target_index(lefts: &[f32], widths: &[f32], from: usize, dx: f32) -> usize {
    let mut to = from;
    if dx > 0. {
        let edge = lefts[from] + widths[from] + dx;
        for j in from + 1..lefts.len() {
            if edge > lefts[j] + widths[j] * 0.5 {
                to = j;
            } else {
                break;
            }
        }
    } else if dx < 0. {
        let edge = lefts[from] + dx;
        for j in (0..from).rev() {
            if edge < lefts[j] + widths[j] * 0.5 {
                to = j;
            } else {
                break;
            }
        }
    }
    to
}

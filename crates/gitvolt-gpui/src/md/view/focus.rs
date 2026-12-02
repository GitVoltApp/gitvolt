//! Tab focus over a body's links, buttons and `<details>`, and opening or closing a `<details>` in the tree.

use super::Focus;
use crate::md::boxes::{BoxKind, BoxNode, Item};

pub(super) fn walk_focus(node: &BoxNode, out: &mut Vec<(Focus, usize)>) {
    match &node.kind {
        BoxKind::Inline(ib) => {
            let mut last = None;
            for it in &ib.items {
                match it {
                    Item::Text { range, style } | Item::Kbd { range, style } => {
                        if let Some(l) = style.link.filter(|l| last != Some(*l)) {
                            out.push((Focus::Link(l), range.start));
                            last = Some(l);
                        }
                    }
                    Item::Image { slot, style } => {
                        if let Some(l) = style.link {
                            if last != Some(l) {
                                out.push((Focus::Link(l), ib.range.start));
                                last = Some(l);
                            }
                        } else {
                            out.push((Focus::Image(*slot), ib.range.start));
                        }
                    }
                    _ => {}
                }
            }
        }
        BoxKind::Flow(kids) => kids.iter().for_each(|k| walk_focus(k, out)),
        BoxKind::Details { summary, body, open } => {
            out.push((Focus::Summary(node.id), node.start));
            walk_focus(summary, out);
            if *open {
                body.iter().for_each(|k| walk_focus(k, out));
            }
        }
        BoxKind::Table(t) => t.rows.iter().for_each(|r| r.cells.iter().for_each(|c| walk_focus(&c.content, out))),
        BoxKind::Columns { cols, .. } => cols.iter().for_each(|k| walk_focus(k, out)),
        BoxKind::Code(c) if c.copy_button => out.push((Focus::Copy(c.index), node.start)),
        _ => {}
    }
}

pub(super) fn slots_of(node: &BoxNode, top: usize, out: &mut Vec<(u32, usize)>) {
    match &node.kind {
        BoxKind::Inline(ib) => {
            for it in &ib.items {
                if let Item::Image { slot, .. } = it {
                    out.push((*slot, top));
                }
            }
        }
        BoxKind::Flow(kids) => kids.iter().for_each(|k| slots_of(k, top, out)),
        BoxKind::Details { summary, body, .. } => {
            slots_of(summary, top, out);
            body.iter().for_each(|k| slots_of(k, top, out));
        }
        BoxKind::Table(t) => t.rows.iter().for_each(|r| r.cells.iter().for_each(|c| slots_of(&c.content, top, out))),
        BoxKind::Columns { cols, .. } => cols.iter().for_each(|k| slots_of(k, top, out)),
        _ => {}
    }
}

/// What a diagram's box holds now.
pub(super) fn set_kids(node: &mut BoxNode, id: u32, new: Vec<BoxNode>) -> bool {
    fn go(node: &mut BoxNode, id: u32, new: &mut Option<Vec<BoxNode>>) -> bool {
        if node.id == id
            && let BoxKind::Flow(kids) = &mut node.kind
        {
            *kids = new.take().unwrap_or_default();
            return true;
        }
        match &mut node.kind {
            BoxKind::Flow(kids) => kids.iter_mut().any(|k| go(k, id, new)),
            BoxKind::Details { summary, body, .. } => go(summary, id, new) || body.iter_mut().any(|k| go(k, id, new)),
            BoxKind::Table(t) => t.rows.iter_mut().any(|r| r.cells.iter_mut().any(|c| go(&mut c.content, id, new))),
            BoxKind::Columns { cols, .. } => cols.iter_mut().any(|k| go(k, id, new)),
            _ => false,
        }
    }
    go(node, id, &mut Some(new))
}

/// Each `details` of the tree, in order: what a read of the same file again keeps open.
pub(super) fn walk_details(node: &mut BoxNode, f: &mut dyn FnMut(&mut bool)) {
    match &mut node.kind {
        BoxKind::Details { open, summary, body } => {
            f(open);
            walk_details(summary, f);
            body.iter_mut().for_each(|k| walk_details(k, f));
        }
        BoxKind::Flow(kids) => kids.iter_mut().for_each(|k| walk_details(k, f)),
        BoxKind::Table(t) => {
            t.rows.iter_mut().for_each(|r| r.cells.iter_mut().for_each(|c| walk_details(&mut c.content, f)))
        }
        BoxKind::Columns { cols, .. } => cols.iter_mut().for_each(|k| walk_details(k, f)),
        _ => {}
    }
}

pub(super) fn toggle_in(node: &mut BoxNode, id: u32) -> bool {
    if node.id == id
        && let BoxKind::Details { open, .. } = &mut node.kind
    {
        *open = !*open;
        return true;
    }
    match &mut node.kind {
        BoxKind::Flow(kids) => kids.iter_mut().any(|k| toggle_in(k, id)),
        BoxKind::Details { summary, body, .. } => toggle_in(summary, id) || body.iter_mut().any(|k| toggle_in(k, id)),
        BoxKind::Table(t) => t.rows.iter_mut().any(|r| r.cells.iter_mut().any(|c| toggle_in(&mut c.content, id))),
        BoxKind::Columns { cols, .. } => cols.iter_mut().any(|k| toggle_in(k, id)),
        _ => false,
    }
}

pub(super) fn contains_id(node: &BoxNode, id: u32) -> bool {
    if node.id == id {
        return true;
    }
    match &node.kind {
        BoxKind::Flow(kids) => kids.iter().any(|k| contains_id(k, id)),
        BoxKind::Details { summary, body, .. } => contains_id(summary, id) || body.iter().any(|k| contains_id(k, id)),
        BoxKind::Table(t) => t.rows.iter().any(|r| r.cells.iter().any(|c| contains_id(&c.content, id))),
        BoxKind::Columns { cols, .. } => cols.iter().any(|k| contains_id(k, id)),
        _ => false,
    }
}

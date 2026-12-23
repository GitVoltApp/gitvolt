//! The order the graph's columns show in, one for every repository (`ui/src/graph/columnOrder.ts`): `columnOrder` in the
//! settings. Branch / Tag and Graph are a pair, side by side (a line joins a label to its node), and move as one item,
//! which goes by `Col::Graph`. A hidden column keeps its place.

use super::{Col, Columns};
use crate::ui::lift::{target_index, unit_range};
use serde_json::{Value, json};

/// What moves, in the default order.
const ITEMS: [Col; 6] = [Col::Graph, Col::Message, Col::Author, Col::Date, Col::Pipeline, Col::Sha];

impl Col {
    /// Its name in the settings and the profile.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Col::Labels => "labels",
            Col::Graph => "graph",
            Col::Pipeline => "pipeline",
            Col::Message => "message",
            Col::Author => "author",
            Col::Date => "date",
            Col::Sha => "sha",
        }
    }

    fn of_key(key: &str) -> Option<Col> {
        [Col::Labels].into_iter().chain(ITEMS).find(|c| c.key() == key)
    }

    /// The item it moves with.
    pub(crate) fn item(self) -> Col {
        if self == Col::Labels { Col::Graph } else { self }
    }

    /// The item's name, in Settings and in tooltips.
    pub(crate) fn item_name(self) -> &'static str {
        match self {
            Col::Labels | Col::Graph => "Branch / Tag and Graph",
            Col::Pipeline => "Pipeline status",
            Col::Message => "Commit message",
            Col::Author => "Author",
            Col::Date => super::date_column_name().0,
            Col::Sha => "SHA",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ColumnOrder([Col; 7]);

impl Default for ColumnOrder {
    fn default() -> Self {
        Self::of(ITEMS)
    }
}

impl ColumnOrder {
    fn of(items: [Col; 6]) -> Self {
        let mut all = [Col::Labels; 7];
        let mut at = 0;
        for c in items {
            // The pair's first is already what the array was made of.
            at += usize::from(c == Col::Graph);
            all[at] = c;
            at += 1;
        }
        Self(all)
    }

    /// What the settings hold, whatever it is: a name it doesn't know or has had already is dropped, a missing column
    /// goes after the one it follows by default, and Branch / Tag goes beside Graph.
    pub(crate) fn read(saved: &Value) -> Self {
        let names: Vec<Col> = saved.as_array().into_iter().flatten().filter_map(|n| Col::of_key(n.as_str()?)).collect();
        let graph = names.contains(&Col::Graph);
        let mut items: Vec<Col> = Vec::with_capacity(ITEMS.len());
        for c in names.into_iter().filter(|c| *c != Col::Labels || !graph).map(Col::item) {
            if !items.contains(&c) {
                items.push(c);
            }
        }
        let mut before = None;
        for c in ITEMS {
            if !items.contains(&c) {
                let at = before.and_then(|b| items.iter().position(|x| *x == b)).map_or(0, |at| at + 1);
                items.insert(at, c);
            }
            before = Some(c);
        }
        items.try_into().map_or_else(|_| Self::default(), Self::of)
    }

    /// What the settings keep: nothing for the default order.
    pub(crate) fn saved(self) -> Value {
        if self == Self::default() { json!([]) } else { json!(self.0.map(Col::key)) }
    }

    /// Every column, left to right, the hidden ones too.
    pub(crate) fn columns(self) -> [Col; 7] {
        self.0
    }

    /// What moves, left to right.
    pub(crate) fn items(self) -> [Col; 6] {
        let mut out = ITEMS;
        for (to, c) in out.iter_mut().zip(self.0.into_iter().filter(|c| *c != Col::Labels)) {
            *to = c;
        }
        out
    }

    /// The item at `from` taken to place `to`, the ones between moving over.
    pub(crate) fn moved(self, from: usize, to: usize) -> Self {
        let mut items = self.items();
        if from < to {
            items[from..=to].rotate_left(1);
        } else {
            items[to..=from].rotate_right(1);
        }
        Self::of(items)
    }

    /// `item` put right before `onto`, or right `after` it.
    pub(crate) fn beside(self, item: Col, onto: Col, after: bool) -> Self {
        let items = self.items();
        let at = |c: Col| items.iter().position(|x| *x == c.item()).unwrap_or(0);
        let (from, onto) = (at(item), at(onto));
        // Its own place empties first: what's past it is one place less.
        let to = onto + usize::from(after) - usize::from(from < onto + usize::from(after));
        self.moved(from, to)
    }
}

impl Columns {
    pub(crate) fn in_order(self, order: ColumnOrder) -> Self {
        Self { order, ..self }
    }

    /// A column's width; 0 for a hidden one.
    pub(crate) fn width(&self, col: Col) -> f32 {
        match col {
            Col::Labels => self.labels,
            Col::Graph => self.graph,
            Col::Pipeline => self.pipeline,
            Col::Message => self.message,
            Col::Author => self.author,
            Col::Date => self.date,
            Col::Sha => self.sha,
        }
    }

    /// Where a column starts, from the row's left.
    pub(crate) fn x(&self, col: Col) -> f32 {
        self.order.columns().into_iter().take_while(|c| *c != col).map(|c| self.width(c)).sum()
    }

    /// The right edge of the last column.
    pub(crate) fn end(&self) -> f32 {
        self.order.columns().into_iter().map(|c| self.width(c)).sum()
    }

    /// The column at `x`; `None` past the last one.
    pub(crate) fn at(&self, x: f32) -> Option<Col> {
        let mut left = 0.;
        self.order.columns().into_iter().find(|c| {
            left += self.width(*c);
            x < left
        })
    }

    /// An item's left and width: the pair's from its first label to the end of the graph.
    fn span(&self, item: Col) -> (f32, f32) {
        if item == Col::Graph {
            (self.x(Col::Labels), self.labels + self.graph)
        } else {
            (self.x(item), self.width(item))
        }
    }

    /// What moves and shows, left to right.
    fn shown(&self) -> impl Iterator<Item = Col> {
        self.order.items().into_iter().filter(|c| self.span(*c).1 > 0.)
    }

    /// What to go beside to take place `to` among the shown ones, from place `from`: the one passed last, so a hidden
    /// column keeps its side of that one; at either end of the table, the order's own end, hidden columns there or not.
    fn neighbour(&self, from: usize, to: usize) -> Option<(Col, bool)> {
        let items = self.order.items();
        if to == 0 {
            Some((items[0], false))
        } else if to + 1 == self.shown().count() {
            Some((items[items.len() - 1], true))
        } else {
            Some((self.shown().nth(to)?, to > from))
        }
    }

    /// `item`'s place among what shows.
    pub(crate) fn place(&self, item: Col) -> Option<usize> {
        self.shown().position(|c| c == item)
    }

    /// The order with `item` at place `to` among what shows.
    pub(crate) fn placed(&self, item: Col, to: usize) -> Option<ColumnOrder> {
        let from = self.place(item)?;
        if to == from {
            return Some(self.order);
        }
        let (onto, after) = self.neighbour(from, to)?;
        Some(self.order.beside(item, onto, after))
    }

    /// `item`'s header dragged `dx` along: how far it goes, over the other headers, and the place it would take; `held`,
    /// the one it had last, for a little longer (`lift::target_index`).
    pub(crate) fn dragged(&self, item: Col, dx: f32, held: usize) -> Option<(f32, usize)> {
        let from = self.place(item)?;
        let (lefts, widths): (Vec<f32>, Vec<f32>) = self.shown().map(|c| self.span(c)).unzip();
        let (lo, hi) = unit_range(&lefts, &widths, from, (0., self.end()));
        let dx = dx.clamp(lo, hi);
        Some((dx, target_index(&lefts, &widths, from, dx, Some(held))))
    }

    /// The order with `item` past its shown neighbour on one side; `None` at that edge of the table.
    pub(crate) fn stepped(&self, item: Col, right: bool) -> Option<ColumnOrder> {
        let from = self.place(item.item())?;
        let to = if right { from + 1 } else { from.checked_sub(1)? };
        if to < self.shown().count() { self.placed(item.item(), to) } else { None }
    }

    /// Whether a WIP row's message runs over `col` too: it has no author or date, so it takes the cells of those that
    /// come right after Message (by default, both).
    pub(crate) fn under_wip(&self, col: Col) -> bool {
        self.order
            .columns()
            .into_iter()
            .skip_while(|c| *c != Col::Message)
            .skip(1)
            .filter(|c| self.width(*c) > 0.)
            .take_while(|c| matches!(c, Col::Author | Col::Date))
            .any(|c| c == col)
    }

    /// A WIP row's message's width.
    pub(crate) fn wip_width(&self) -> f32 {
        let over = |c: Col| if self.under_wip(c) { self.width(c) } else { 0. };
        self.message + over(Col::Author) + over(Col::Date)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnPrefs, allocate_columns};
    use std::collections::HashSet;
    use std::prelude::v1::test;

    fn read(names: &[&str]) -> String {
        shown(ColumnOrder::read(&json!(names)))
    }

    fn shown(o: ColumnOrder) -> String {
        o.columns().map(Col::key).join(" ")
    }

    const DEFAULT: &str = "labels graph message author date pipeline sha";

    #[test]
    fn a_damaged_order_is_read_for_what_it_says() {
        for v in [Value::Null, json!([]), json!("sha"), json!({ "sha": 1 }), json!([1, null, "later"])] {
            assert_eq!(shown(ColumnOrder::read(&v)), DEFAULT, "{v}");
        }
        assert_eq!(
            read(&["pipeline", "labels", "graph", "sha", "message", "author", "date"]),
            "pipeline labels graph sha message author date"
        );
        // Unknown and repeated names.
        assert_eq!(read(&["sha", "later", "sha", "graph", "SHA"]), "sha labels graph message author date pipeline");
        // A missing one after the one it follows by default.
        assert_eq!(read(&["date", "message", "graph"]), "date pipeline sha message author labels graph");
        assert_eq!(read(&["author"]), DEFAULT);
        // One saved with Pipeline status somewhere else keeps it there.
        assert_eq!(
            read(&["labels", "graph", "pipeline", "message", "author", "date", "sha"]),
            "labels graph pipeline message author date sha"
        );
        // The pair, rejoined where Graph is; where Branch / Tag is without it.
        assert_eq!(
            read(&["labels", "pipeline", "message", "graph", "author", "date", "sha"]),
            "pipeline message labels graph author date sha"
        );
        assert_eq!(read(&["pipeline", "labels", "message"]), "pipeline sha labels graph message author date");
    }

    #[test]
    fn the_default_order_is_kept_as_none_and_another_reads_back() {
        assert_eq!(ColumnOrder::default().saved(), json!([]));
        let o = ColumnOrder::default().beside(Col::Pipeline, Col::Graph, false);
        assert_eq!(o.saved(), json!(["pipeline", "labels", "graph", "message", "author", "date", "sha"]));
        assert_eq!(ColumnOrder::read(&o.saved()), o);
        assert_eq!(o.beside(Col::Pipeline, Col::Sha, false).saved(), json!([]));
    }

    #[test]
    fn an_item_moves_beside_another_and_the_pair_as_one() {
        let d = ColumnOrder::default();
        assert_eq!(shown(d.beside(Col::Sha, Col::Message, false)), "labels graph sha message author date pipeline");
        assert_eq!(shown(d.beside(Col::Labels, Col::Date, true)), "message author date labels graph pipeline sha");
        assert_eq!(shown(d.beside(Col::Pipeline, Col::Labels, false)), "pipeline labels graph message author date sha");
        assert_eq!(d.beside(Col::Author, Col::Message, true), d);
        assert_eq!(d.beside(Col::Author, Col::Author, true), d);
        assert_eq!(shown(d.moved(0, 5)), "message author date pipeline sha labels graph");
        assert_eq!(d.moved(0, 5).moved(5, 0), d);
    }

    fn columns(hidden: &[Col], order: ColumnOrder) -> Columns {
        let hidden: HashSet<Col> = hidden.iter().copied().collect();
        allocate_columns(&ColumnPrefs::default(), 1400., &hidden, 2, false).in_order(order)
    }

    #[test]
    fn columns_start_where_the_order_puts_them() {
        let c = columns(&[], ColumnOrder::default());
        assert_eq!((c.x(Col::Labels), c.x(Col::Graph), c.x(Col::Message)), (0., 200., 200. + c.graph));
        assert_eq!((c.x(Col::Pipeline), c.x(Col::Sha)), (1400. - c.sha - c.pipeline, 1400. - c.sha), "before SHA");
        assert_eq!(c.end(), 1400.);
        let c = c.in_order(ColumnOrder::read(&json!(["pipeline", "labels", "graph", "sha", "message"])));
        assert_eq!((c.x(Col::Pipeline), c.x(Col::Labels), c.x(Col::Graph)), (0., 26., 226.));
        assert_eq!(c.x(Col::Message), 226. + c.graph + c.sha);
        assert_eq!([3., 30., 1399.].map(|x| c.at(x)), [Col::Pipeline, Col::Labels, Col::Date].map(Some));
        assert_eq!(c.at(1400.), None, "past the last one");
    }

    /// `item` dragged `dx` from rest: the order a drop gives.
    fn dropped(c: &Columns, item: Col, dx: f32) -> String {
        let (_, to) = c.dragged(item, dx, c.place(item).unwrap()).unwrap();
        shown(c.placed(item, to).unwrap())
    }

    #[test]
    fn a_header_passes_another_by_its_leading_edge_however_wide_either_is() {
        // Message, the widest, beside Pipeline status, the narrowest.
        let c = columns(&[], ColumnOrder::read(&json!(["graph", "message", "pipeline", "author", "date", "sha"])));
        assert!(c.message > 600. && c.pipeline == 26.);
        assert_eq!(dropped(&c, Col::Message, 24.), "labels graph pipeline message author date sha", "a short way");
        assert_eq!(c.dragged(Col::Message, 12., 1), Some((12., 1)), "but not at once");
        let back = -c.message / 2. - 11.;
        assert_eq!(dropped(&c, Col::Pipeline, back), "labels graph pipeline message author date sha");
        assert_eq!(dropped(&c, Col::Pipeline, back + 22.), shown(c.order), "past the wide one's middle, not before");
    }

    #[test]
    fn a_header_stays_over_the_others_and_never_lands_inside_the_pair() {
        let c = columns(&[], ColumnOrder::default());
        let (dx, to) = c.dragged(Col::Sha, -5000., 5).unwrap();
        assert_eq!((dx, to), (-c.x(Col::Sha), 0));
        assert_eq!(dropped(&c, Col::Sha, dx), "sha labels graph message author date pipeline");
        assert_eq!(c.dragged(Col::Sha, 40., 5), Some((0., 5)), "already last");
        // Its leading edge over the pair's boundary, past the pair's middle: after both; past the middle, before both.
        let pair = c.labels + c.graph;
        assert_eq!(dropped(&c, Col::Sha, c.labels - c.x(Col::Sha)), "labels graph sha message author date pipeline");
        assert_eq!(
            dropped(&c, Col::Sha, pair / 2. - 11. - c.x(Col::Sha)),
            "sha labels graph message author date pipeline"
        );
        let (dx, _) = c.dragged(Col::Graph, 5000., 0).unwrap();
        assert_eq!(dx, 1400. - pair, "the pair as one, to the table's end");
        assert_eq!(dropped(&c, Col::Graph, dx), "message author date pipeline sha labels graph");
    }

    #[test]
    fn a_narrow_last_header_can_be_passed_to_the_end() {
        let order = json!(["graph", "message", "author", "date", "sha", "pipeline"]);
        let c = columns(&[], ColumnOrder::read(&order));
        assert_eq!(dropped(&c, Col::Sha, 5000.), "labels graph message author date pipeline sha");
    }

    #[test]
    fn a_hidden_column_keeps_its_place_and_is_passed_unseen() {
        let c = columns(&[Col::Pipeline, Col::Author], ColumnOrder::default());
        // One step takes Date past Message; Author stays right after Message.
        assert_eq!(shown(c.stepped(Col::Date, false).unwrap()), "labels graph date message author pipeline sha");
        assert_eq!(shown(c.stepped(Col::Message, false).unwrap()), "message labels graph author date pipeline sha");
        // First is first, and last last, whatever is hidden there; and what's put back where it was moves nothing.
        let c = columns(
            &[Col::Pipeline],
            ColumnOrder::read(&json!(["pipeline", "graph", "message", "author", "date", "sha"])),
        );
        assert_eq!(shown(c.stepped(Col::Message, false).unwrap()), "message pipeline labels graph author date sha");
        assert_eq!(c.placed(Col::Graph, 0), Some(c.order));
        let c = columns(&[Col::Sha], ColumnOrder::default());
        assert_eq!(dropped(&c, Col::Graph, 5000.), "message author date pipeline sha labels graph");
        let hidden = columns(&[Col::Labels], ColumnOrder::default());
        let o = hidden.stepped(Col::Graph, true).unwrap();
        assert_eq!(shown(o), "message labels graph author date pipeline sha", "Branch / Tag goes along, hidden");
        assert!(hidden.stepped(Col::Graph, false).is_none() && hidden.stepped(Col::Sha, true).is_none());
    }

    #[test]
    fn a_wip_rows_message_takes_the_author_and_date_cells_right_after_it() {
        let wip = |hidden: &[Col], names: &[&str]| {
            let c = columns(hidden, ColumnOrder::read(&json!(names)));
            (c.under_wip(Col::Author), c.under_wip(Col::Date), c.wip_width() - c.message)
        };
        assert_eq!(wip(&[], &[]), (true, true, 330.));
        assert_eq!(wip(&[], &["author", "message", "date"]), (false, true, 170.));
        assert_eq!(wip(&[], &["message", "sha", "author", "date"]), (false, false, 0.));
        // A hidden column between them is in no one's way.
        assert_eq!(wip(&[Col::Sha], &["message", "sha", "author", "date"]), (true, true, 330.));
    }
}

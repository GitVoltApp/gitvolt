//! The theme editor's live preview of the graph: a fixed history drawn by the graph's own painter.

use super::CHIP_SPACING;
use super::chips::{Look, chip_inner, chips_end};
use crate::graph::{RowGeometry, paint_row};
use crate::model::*;
use crate::theme;
use crate::ui::tooltip::Placement;
use gitvolt_graph::NodeKind;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

/// The live preview's history (`LivePreview.tsx`), as the graph builder lays it out: `feature/trade-ui` forks from main
/// (row 4), gets two commits beside one on main, and is merged back (row 0).
pub(crate) fn preview_rows() -> Vec<RowView> {
    const TOP: u32 = 0;
    const BOTTOM: u32 = 1;
    const FULL: u32 = 2;
    let seg =
        |from: u32, to: u32, half: u32, color: u32| decode_segment(from | (to << 10) | (half << 20) | (color << 22));
    let local = |name: &str, head: bool, remote: bool| Chip {
        name: name.to_string().into(),
        head,
        local: true,
        remote,
        tag: false,
        remotes: if remote { vec![("origin".to_string(), format!("refs/remotes/origin/{name}"))] } else { Vec::new() },
        worktree: None,
        mismatch: None,
        ..Default::default()
    };
    let row =
        |n: usize, kind: NodeKind, lane: u16, segments: Vec<Seg>, summary: &str, author: &str, chips: Vec<Chip>| {
            let email = format!("{}@example.com", author.split(' ').next().unwrap_or_default().to_lowercase());
            RowView {
                id: n.to_string().repeat(40).into(),
                kind,
                lane,
                color: lane as u8,
                segments,
                summary: summary.to_string().into(),
                author: author.to_string().into(),
                date: SharedString::default(),
                time: 0,
                author_time: 0,
                sha: SharedString::default(),
                initials: initials(author).into(),
                avatar: avatar_lane(author, &email, 10),
                chips,
                worktree: None,
                email,
                parents: Vec::new(),
                stash_branch: None,
                mr_refs: Vec::new(),
                body: SharedString::default(),
                wip: None,
                collapsed: None,
                fold: None,
                ghosts: Vec::new(),
            }
        };
    vec![
        row(
            1,
            NodeKind::Merge,
            0,
            vec![seg(0, 0, BOTTOM, 0), seg(0, 1, BOTTOM, 1)],
            "Merge branch 'feature/trade-ui'",
            "Mira Okonkwo",
            vec![local("main", true, true)],
        ),
        row(
            2,
            NodeKind::Commit,
            1,
            vec![seg(0, 0, FULL, 0), seg(1, 1, TOP, 1), seg(1, 1, BOTTOM, 1)],
            "Trade screen lists the cargo hold",
            "Tobin Vasquez",
            vec![local("feature/trade-ui", false, false)],
        ),
        row(
            3,
            NodeKind::Commit,
            0,
            vec![seg(0, 0, TOP, 0), seg(0, 0, BOTTOM, 0), seg(1, 1, FULL, 1)],
            "Fuel gauge reads the tank",
            "Mira Okonkwo",
            Vec::new(),
        ),
        row(
            4,
            NodeKind::Commit,
            1,
            vec![seg(0, 0, FULL, 0), seg(1, 1, TOP, 1), seg(1, 1, BOTTOM, 1)],
            "Trade screen: buy and sell prices",
            "Tobin Vasquez",
            Vec::new(),
        ),
        row(
            5,
            NodeKind::Commit,
            0,
            vec![seg(0, 0, TOP, 0), seg(1, 0, TOP, 1), seg(0, 0, BOTTOM, 0)],
            "Cargo hold has a weight limit",
            "Juno Halloran",
            Vec::new(),
        ),
    ]
}

/// The theme editor's live preview of the graph (`PreviewGraph`): a few rows drawn by the graph's own painter and chips, the
/// third selected with main's dimmed chip, in the applied theme. Inert.
pub(crate) fn preview_graph(width: f32, cx: &App) -> AnyElement {
    const LABELS: f32 = 120.;
    const SELECTED: usize = 2;
    let rows = Rc::new(preview_rows());
    let graph_w = auto_graph_width(2);
    let row_h = crate::metrics::row_h();
    let mut out = div().relative().w(px(width)).h(px(row_h * rows.len() as f32)).overflow_hidden().text_size(px(13.));
    for (ix, row) in rows.iter().enumerate() {
        let selected = ix == SELECTED;
        let dim = selected.then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(crate::metrics::chip_h()))
                .px(px(5.))
                .rounded(px(3.))
                .bg(theme::lane_alpha(0, 0.45))
                .text_color(theme::text_selected())
                .opacity(0.5)
                .child("main")
        });
        let geometry = RowGeometry {
            chips_end: chips_end(row, LABELS, None, cx),
            graph_x: LABELS,
            graph_w,
            clipped: false,
            selected,
            head: ix == 0,
        };
        let painter = rows.clone();
        let labels = div()
            .flex()
            .flex_none()
            .w(px(LABELS))
            .h(px(row_h))
            .items_center()
            .gap(px(CHIP_SPACING))
            .pl(px(crate::metrics::cell_pad()))
            .overflow_hidden()
            // A selected row's ground is under its message and the columns after it, not its chips (graph.css).
            .children(row.chips.iter().map(|c| {
                let look = Look { lit: selected, ..Default::default() };
                chip_inner(c, row.color as usize, look, None, Placement::Below)
            }))
            .children(dim);
        let message = div()
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(row_h))
            .items_center()
            .px(px(crate::metrics::cell_pad()))
            .text_color(if selected { theme::text_selected() } else { theme::text_normal() })
            .when(selected, |d| d.bg(theme::selected_row()))
            .child(div().min_w_0().truncate().child(row.summary.clone()));
        out = out.child(
            div()
                .absolute()
                .top(px(ix as f32 * row_h))
                .left_0()
                .w(px(width))
                .h(px(row_h))
                .flex()
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| paint_row(bounds, &painter[ix], ix, geometry, None, window, cx),
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .child(labels)
                .child(div().flex_none().w(px(graph_w)))
                .child(message),
        );
    }
    out.into_any_element()
}

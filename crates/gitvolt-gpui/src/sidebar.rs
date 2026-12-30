//! The left sidebar (`ui/src/sidebar`): stacked panels sharing the column's height, one filter over
//! all of them, dividers between open panels, the width's resizer, and the narrow strip. `build_panels`
//! and `layout_panels` are `model.ts` and `layout.ts`.

mod actions;
mod model;
mod picks;
mod state;
mod view;

pub(crate) use model::{
    ItemKind, Section, SectionKind, SideItem, section_key, sections_of, stash_label, with_active_sidebar,
};
pub(crate) use picks::Picked;
pub(crate) use state::{Edge, LastPush, PushCache, SideDrag, SideState, push_key};
pub(crate) use view::{add_button, narrow_strip, sidebar, tilde, upstream_warning};

const HEADER_H: f32 = 26.;
const ROW_H: f32 = 24.;
const MIN_ROWS: f32 = 3.;
const MIN_PANEL_H: f32 = HEADER_H + MIN_ROWS * ROW_H;
const ICON_W: f32 = 13.;
const ROW_GAP: f32 = 6.;
const ROW_PAD: f32 = 8.;
const DEFAULT_WEIGHT: f32 = 200.;
pub(crate) const DEFAULT_SIDEBAR_W: f32 = 240.;
pub(crate) const MIN_W: f32 = 160.;
pub(crate) const MAX_W: f32 = 480.;
pub(crate) const NARROW_W: f32 = 41.;
const FILTER_H: f32 = 40.;

/// A tree row's left padding at `depth` (1-based): a child's icon sits under its parent's name.
fn row_indent(depth: u8) -> f32 {
    ROW_PAD + (f32::from(depth.max(1)) - 1.) * (ICON_W + ROW_GAP)
}

#[cfg(test)]
mod tests;

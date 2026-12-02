# GitVolt's patch to `gpui`

Zed's `gpui` at the revision `crates/gitvolt-gpui` pins (`c84af5b99cbc366d675064e52b23664a015b6e35`), Apache-2.0
(`LICENSE-APACHE`). Only `src/`, `build.rs` and `resources/` are copied; `Cargo.toml` has the workspace's fields written
out, and no examples, benches or tests.

## Why

GPUI rounds every authored length (sizes, padding, margins, gaps) and every measured text box to whole device pixels
before layout, then snaps each box's edges after it. Chromium lays out in 1/64 px units and snaps only the edges. At a
fractional scale (120 %) the GPUI build's boxes were each up to half a device pixel off the web build's: a 28 px graph
row was 34 device pixels instead of 33.6, so the graph drifted a pixel every few rows, and a settings page's rows came
out a pixel short each.

## What

- `src/taffy.rs`: lengths and stretched root sizes are rounded to 1/64 device px (`to_layout_unit`), measured leaves
  rounded up to 1/64 (so text measured again still fits its box). Border widths keep their whole-pixel rounding, as
  Chromium's do, and the post-layout edge snapping is unchanged, so edges stay crisp.
- `src/element.rs`, `src/window.rs`: `layout_as_root` returns the size as laid out (`Window::layout_size`), not the span
  of its snapped edges, so a uniform list stacks its rows at the measured 33.6 px.

Drop the patch (and the `[patch]` entry in the workspace's Cargo.toml) when moving to a GPUI that lays out this way.

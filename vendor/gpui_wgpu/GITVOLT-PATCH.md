# GitVolt patch: Zed's gpui_wgpu

Vendored from `crates/gpui_wgpu` of `zed-industries/zed` at `c84af5b99cbc366d675064e52b23664a015b6e35` (Zed v1.27.0, the
revision `crates/gitvolt-gpui` pins GPUI to). License unchanged: Apache-2.0 (`LICENSE-APACHE`). The manifest has Zed's
workspace fields written out; the benches and their dev-dependencies are left out.

Pulled in by `[patch."https://github.com/zed-industries/zed"]` in the workspace root `Cargo.toml`, so GPUI and every crate
of Zed's that uses `gpui_wgpu` get this one.

**The change** (`src/cosmic_text_system.rs`, each spot marked `GitVolt`): upstream loads every face at `Weight::NORMAL`,
shapes with the face's own weight and rasterizes with no variation coordinates. A variable font (Ubuntu as Ubuntu 26.04
ships it, every file of the family one `[wdth,wght]` font) then drew its default instance for every weight: no bold, and
the UI text lighter than Chromium's. Now a face with a `wght` axis asked for another weight gets an instance of its own at
that weight (`weighted`, kept per face and weight), which cosmic-text shapes at that weight and swash draws, measures and
advances with that weight's normalized coordinates (`weight_coords`). Static faces are untouched.

**Re-vendoring:** copy `crates/gpui_wgpu/src` from the new revision and re-apply the hunks marked `GitVolt` (they're
small and local: the `LoadedFont` fields, `weighted_ids`, `weighted`, `font_match_properties`' weight, the coordinates in
`typographic_bounds`, `advance` and `render_glyph_image`, and the two helpers at the end); update the revisions here and
in `Cargo.toml`.

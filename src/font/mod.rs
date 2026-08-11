//! Font generation and glyph rendering for Korean translation.
//!
//! Handles tile decoding, grid rendering, and font CEL analysis.

pub mod grid;
pub mod korean;
pub mod sprite;
pub mod tile;

pub use grid::{
    combine_1x2, combine_2x1, combine_2x2, combine_nxm, interleave_halves, render_grid_png,
    render_grid_png_indexed, render_grid_png_with_labels, GridConfig,
};
pub use korean::{
    generate_tiles, load_font, patch_font16b_at_tile, patch_font16b_glyph, render_glyph,
    zone_c_tile_code, zone_c_tile_offsets, RenderMode, ZONE_B_16X16_SLOTS, ZONE_C_TILE_OFFSET,
};
pub use tile::{decode_tile, decode_tiles, remap_bg_indices, DecodedTile, TileFormat};

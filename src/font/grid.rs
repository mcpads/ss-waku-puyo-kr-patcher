use super::tile::DecodedTile;
use anyhow::{Context, Result};
use std::io::BufWriter;

/// 3x5 pixel bitmaps for digits 0-9.
const DIGIT_BITMAPS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111], // 0
    [0b010, 0b110, 0b010, 0b010, 0b111], // 1
    [0b111, 0b001, 0b111, 0b100, 0b111], // 2
    [0b111, 0b001, 0b111, 0b001, 0b111], // 3
    [0b101, 0b101, 0b111, 0b001, 0b001], // 4
    [0b111, 0b100, 0b111, 0b001, 0b111], // 5
    [0b111, 0b100, 0b111, 0b101, 0b111], // 6
    [0b111, 0b001, 0b010, 0b010, 0b010], // 7
    [0b111, 0b101, 0b111, 0b101, 0b111], // 8
    [0b111, 0b101, 0b111, 0b001, 0b111], // 9
];

fn draw_digit(
    img: &mut [u8],
    img_w: usize,
    x: usize,
    y: usize,
    digit: u8,
    digit_scale: usize,
    color: u8,
) {
    if digit > 9 {
        return;
    }
    let bitmap = &DIGIT_BITMAPS[digit as usize];
    for (row, &bitmap_row) in bitmap.iter().enumerate().take(5) {
        for col in 0..3 {
            let bit = (bitmap_row >> (2 - col)) & 1;
            if bit == 1 {
                for sy in 0..digit_scale {
                    for sx in 0..digit_scale {
                        let px = x + col * digit_scale + sx;
                        let py = y + row * digit_scale + sy;
                        if px < img_w && py * img_w + px < img.len() {
                            img[py * img_w + px] = color;
                        }
                    }
                }
            }
        }
    }
}

fn draw_number(
    img: &mut [u8],
    img_w: usize,
    x: usize,
    y: usize,
    number: usize,
    digit_scale: usize,
    color: u8,
) -> usize {
    let s = number.to_string();
    let char_w = 3 * digit_scale + digit_scale;
    for (i, ch) in s.chars().enumerate() {
        let d = ch as u8 - b'0';
        draw_digit(img, img_w, x + i * char_w, y, d, digit_scale, color);
    }
    s.len() * char_w
}

/// Grid rendering configuration.
pub struct GridConfig {
    pub cols: usize,
    pub scale: usize,
    /// Horizontal padding between tiles (pixels).
    pub pad_h: usize,
    /// Vertical padding between tiles (pixels).
    pub pad_v: usize,
    pub bg_color: u8,
    /// Alternate cell background color for checkerboard pattern. None = disabled.
    pub checker_color: Option<u8>,
}

impl Default for GridConfig {
    fn default() -> Self {
        Self {
            cols: 16,
            scale: 2,
            pad_h: 1,
            pad_v: 1,
            bg_color: 0,
            checker_color: None,
        }
    }
}

/// Render tiles into a PNG grid image.
pub fn render_grid_png(tiles: &[DecodedTile], config: &GridConfig) -> Result<Vec<u8>> {
    if tiles.is_empty() {
        return Ok(Vec::new());
    }

    let tw = tiles[0].width;
    let th = tiles[0].height;
    let stw = tw * config.scale;
    let sth = th * config.scale;

    let cols = config.cols;
    let rows = tiles.len().div_ceil(cols);

    let img_w = cols * stw + (cols + 1) * config.pad_h;
    let img_h = rows * sth + (rows + 1) * config.pad_v;

    let mut img = vec![config.bg_color; img_w * img_h];

    // Fill checkerboard cell backgrounds
    if let Some(alt) = config.checker_color {
        for idx in 0..tiles.len() {
            let col = idx % cols;
            let row = idx / cols;
            if (col + row) % 2 == 1 {
                let base_x = config.pad_h + col * (stw + config.pad_h);
                let base_y = config.pad_v + row * (sth + config.pad_v);
                for y in 0..sth {
                    for x in 0..stw {
                        img[(base_y + y) * img_w + (base_x + x)] = alt;
                    }
                }
            }
        }
    }

    for (idx, tile) in tiles.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let base_x = config.pad_h + col * (stw + config.pad_h);
        let base_y = config.pad_v + row * (sth + config.pad_v);

        for ty in 0..th {
            for tx in 0..tw {
                let pixel = tile.pixels[ty * tw + tx];
                for sy in 0..config.scale {
                    for sx in 0..config.scale {
                        let ox = base_x + tx * config.scale + sx;
                        let oy = base_y + ty * config.scale + sy;
                        img[oy * img_w + ox] = pixel;
                    }
                }
            }
        }
    }

    encode_grayscale_png(&img, img_w, img_h)
}

/// Render tiles with row index labels in left margin.
pub fn render_grid_png_with_labels(
    tiles: &[DecodedTile],
    config: &GridConfig,
    start_index: usize,
) -> Result<Vec<u8>> {
    render_grid_png_labeled(tiles, config, start_index, false, 1)
}

/// Render tiles with per-tile index labels above each cell.
pub fn render_grid_png_indexed(
    tiles: &[DecodedTile],
    config: &GridConfig,
    start_index: usize,
    stride: usize,
) -> Result<Vec<u8>> {
    render_grid_png_labeled(tiles, config, start_index, true, stride)
}

fn render_grid_png_labeled(
    tiles: &[DecodedTile],
    config: &GridConfig,
    start_index: usize,
    per_tile: bool,
    stride: usize,
) -> Result<Vec<u8>> {
    if tiles.is_empty() {
        return Ok(Vec::new());
    }

    let tw = tiles[0].width;
    let th = tiles[0].height;
    let stw = tw * config.scale;
    let sth = th * config.scale;

    let cols = config.cols;
    let rows = tiles.len().div_ceil(cols);

    let digit_scale = config.scale.max(1);
    let label_h = if per_tile {
        5 * digit_scale + digit_scale
    } else {
        0
    };
    let left_margin = if per_tile {
        0
    } else {
        4 * 4 * digit_scale + 4 * digit_scale
    };

    let cell_h = sth + label_h;
    let grid_w = cols * stw + (cols + 1) * config.pad_h;
    let grid_h = rows * cell_h + (rows + 1) * config.pad_v;

    let img_w = left_margin + grid_w;
    let img_h = grid_h;

    let mut img = vec![config.bg_color; img_w * img_h];

    // Fill checkerboard cell backgrounds
    if let Some(alt) = config.checker_color {
        for idx in 0..tiles.len() {
            let col = idx % cols;
            let row = idx / cols;
            if (col + row) % 2 == 1 {
                let base_x = left_margin + config.pad_h + col * (stw + config.pad_h);
                let base_y = config.pad_v + row * (cell_h + config.pad_v);
                for y in 0..cell_h {
                    for x in 0..stw {
                        let px = base_x + x;
                        let py = base_y + y;
                        if px < img_w && py < img_h {
                            img[py * img_w + px] = alt;
                        }
                    }
                }
            }
        }
    }

    let label_color = if config.bg_color > 127 { 0u8 } else { 255u8 };

    if !per_tile {
        for row in 0..rows {
            let glyph_idx = start_index + row * cols * stride;
            let label_y = config.pad_v + row * (sth + config.pad_v);
            let label_y_centered = label_y + (sth.saturating_sub(5 * digit_scale)) / 2;
            draw_number(
                &mut img,
                img_w,
                digit_scale,
                label_y_centered,
                glyph_idx,
                digit_scale,
                label_color,
            );
        }
    }

    for (idx, tile) in tiles.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let base_x = left_margin + config.pad_h + col * (stw + config.pad_h);
        let base_y = config.pad_v + row * (cell_h + config.pad_v);

        if per_tile {
            let tile_idx = start_index + idx * stride;
            draw_number(
                &mut img,
                img_w,
                base_x,
                base_y,
                tile_idx,
                digit_scale.min(2),
                label_color,
            );
        }

        let tile_y = base_y + label_h;

        for ty in 0..th {
            for tx in 0..tw {
                let pixel = tile.pixels[ty * tw + tx];
                for sy in 0..config.scale {
                    for sx in 0..config.scale {
                        let ox = base_x + tx * config.scale + sx;
                        let oy = tile_y + ty * config.scale + sy;
                        if ox < img_w && oy < img_h {
                            img[oy * img_w + ox] = pixel;
                        }
                    }
                }
            }
        }
    }

    encode_grayscale_png(&img, img_w, img_h)
}

fn encode_grayscale_png(img: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let mut png_data = Vec::new();
    {
        let w = BufWriter::new(&mut png_data);
        let mut encoder = png::Encoder::new(w, width as u32, height as u32);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().context("PNG 헤더 쓰기 실패")?;
        writer.write_image_data(img).context("PNG 데이터 쓰기 실패")?;
    }
    Ok(png_data)
}

/// Combine consecutive 8×8 tiles into larger glyphs with arbitrary WxH layout.
pub fn combine_nxm(tiles: &[DecodedTile], cols: usize, rows: usize) -> Vec<DecodedTile> {
    let per = cols * rows;
    let mut combined = Vec::new();
    for chunk in tiles.chunks(per) {
        if chunk.len() < per {
            break;
        }
        let tw = chunk[0].width;
        let th = chunk[0].height;
        let cw = tw * cols;
        let ch = th * rows;
        let mut pixels = vec![0u8; cw * ch];
        for (i, tile) in chunk.iter().enumerate() {
            let tc = i % cols;
            let tr = i / cols;
            for y in 0..th {
                for x in 0..tw {
                    pixels[(tr * th + y) * cw + (tc * tw + x)] = tile.pixels[y * tw + x];
                }
            }
        }
        combined.push(DecodedTile {
            width: cw,
            height: ch,
            pixels,
        });
    }
    combined
}

/// Combine groups of 4 tiles into 16×16 (2×2 arrangement: TL, TR, BL, BR).
pub fn combine_2x2(tiles: &[DecodedTile]) -> Vec<DecodedTile> {
    combine_nxm(tiles, 2, 2)
}

/// Combine pairs into 8×16 (top-bottom).
pub fn combine_2x1(tiles: &[DecodedTile]) -> Vec<DecodedTile> {
    combine_nxm(tiles, 1, 2)
}

/// Combine pairs into 16×8 (left-right).
pub fn combine_1x2(tiles: &[DecodedTile]) -> Vec<DecodedTile> {
    combine_nxm(tiles, 2, 1)
}

/// Interleave tiles with configurable group size, split point, and block size.
///
/// - `group`: tiles per glyph-half (1 for 8×16, 2 for 16×16)
/// - `split`: split point within each block (0 = half)
/// - `block_size`: process tiles in independent blocks of this size (0 = all at once)
pub fn interleave_halves(
    tiles: Vec<DecodedTile>,
    group: usize,
    split: usize,
    block_size: usize,
) -> Vec<DecodedTile> {
    let group = group.max(1);

    if block_size > 0 && tiles.len() > block_size {
        let mut result = Vec::new();
        let mut remaining = tiles;
        while !remaining.is_empty() {
            let at = block_size.min(remaining.len());
            let rest = remaining.split_off(at);
            let mut interleaved = interleave_halves(remaining, group, split, 0);
            result.append(&mut interleaved);
            remaining = rest;
        }
        return result;
    }

    let half = if split > 0 {
        split.min(tiles.len())
    } else {
        tiles.len() / 2
    };
    let top_groups = half / group;
    let bot_groups = (tiles.len() - half) / group;
    let pairs = top_groups.min(bot_groups);
    if pairs == 0 {
        return tiles;
    }
    let mut slots: Vec<Option<DecodedTile>> = tiles.into_iter().map(Some).collect();
    let mut result = Vec::with_capacity(pairs * group * 2);
    for i in 0..pairs {
        for g in 0..group {
            result.push(slots[i * group + g].take().unwrap());
        }
        for g in 0..group {
            result.push(slots[half + i * group + g].take().unwrap());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::tile::TileFormat;

    #[test]
    fn combine_2x2_basic() {
        let format = TileFormat {
            width: 8,
            height: 8,
            bpp: 4,
        };
        // 4 tiles of all-different values
        let tiles: Vec<DecodedTile> = (0..4)
            .map(|i| {
                let val = (i * 60) as u8;
                DecodedTile {
                    width: format.width,
                    height: format.height,
                    pixels: vec![val; 64],
                }
            })
            .collect();
        let combined = combine_2x2(&tiles);
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].width, 16);
        assert_eq!(combined[0].height, 16);
        // TL pixel
        assert_eq!(combined[0].pixels[0], 0);
        // TR pixel
        assert_eq!(combined[0].pixels[8], 60);
        // BL pixel
        assert_eq!(combined[0].pixels[16 * 8], 120);
        // BR pixel
        assert_eq!(combined[0].pixels[16 * 8 + 8], 180);
    }
}

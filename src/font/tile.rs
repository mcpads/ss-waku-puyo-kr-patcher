/// Tile format configuration.
#[derive(Debug, Clone, Copy)]
pub struct TileFormat {
    pub width: usize,
    pub height: usize,
    /// Bits per pixel (1, 4, or 8).
    pub bpp: usize,
}

impl TileFormat {
    /// Byte size of a single tile.
    pub fn tile_bytes(&self) -> usize {
        self.width * self.height * self.bpp / 8
    }
}

/// A decoded tile as a grayscale pixel array.
pub struct DecodedTile {
    pub width: usize,
    pub height: usize,
    /// Grayscale pixel values (0-255), row-major order.
    pub pixels: Vec<u8>,
}

/// Decode a single tile from raw bytes.
pub fn decode_tile(data: &[u8], format: TileFormat) -> DecodedTile {
    let pixel_count = format.width * format.height;
    let mut pixels = Vec::with_capacity(pixel_count);
    let max_val = (1u16 << format.bpp) - 1;

    match format.bpp {
        1 => {
            for &byte in data.iter().take(format.tile_bytes()) {
                for bit in (0..8).rev() {
                    if pixels.len() >= pixel_count {
                        break;
                    }
                    let val = (byte >> bit) & 1;
                    pixels.push(if val != 0 { 255 } else { 0 });
                }
            }
        }
        4 => {
            for &byte in data.iter().take(format.tile_bytes()) {
                if pixels.len() >= pixel_count {
                    break;
                }
                let hi = (byte >> 4) & 0x0F;
                let lo = byte & 0x0F;
                pixels.push((hi as u16 * 255 / max_val) as u8);
                if pixels.len() < pixel_count {
                    pixels.push((lo as u16 * 255 / max_val) as u8);
                }
            }
        }
        8 => {
            for &byte in data.iter().take(format.tile_bytes()) {
                if pixels.len() >= pixel_count {
                    break;
                }
                pixels.push(byte);
            }
        }
        _ => {
            pixels.resize(pixel_count, 0);
        }
    }

    pixels.resize(pixel_count, 0);

    DecodedTile {
        width: format.width,
        height: format.height,
        pixels,
    }
}

/// Decode multiple tiles from sequential data.
pub fn decode_tiles(data: &[u8], format: TileFormat, count: usize) -> Vec<DecodedTile> {
    let tile_size = format.tile_bytes();
    let mut tiles = Vec::with_capacity(count);

    for i in 0..count {
        let offset = i * tile_size;
        if offset + tile_size > data.len() {
            break;
        }
        tiles.push(decode_tile(&data[offset..offset + tile_size], format));
    }

    tiles
}

/// Remap specific palette indices to a target grayscale value.
///
/// For 4bpp tiles, converts each `bg_index` to its grayscale equivalent,
/// then replaces all matching pixels with `target`.
pub fn remap_bg_indices(tiles: &mut [DecodedTile], bg_indices: &[u8], bpp: usize, target: u8) {
    let max_val = (1u16 << bpp) - 1;
    let remap_from: Vec<u8> = bg_indices
        .iter()
        .map(|&idx| (idx as u16 * 255 / max_val) as u8)
        .collect();
    for tile in tiles.iter_mut() {
        for pixel in tile.pixels.iter_mut() {
            if remap_from.contains(pixel) {
                *pixel = target;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_4bpp_tile() {
        let format = TileFormat { width: 8, height: 8, bpp: 4 };
        assert_eq!(format.tile_bytes(), 32);

        let mut data = vec![0u8; 32];
        data[0] = 0xFC; // pixels: F=255, C=204
        let tile = decode_tile(&data, format);
        assert_eq!(tile.pixels.len(), 64);
        assert_eq!(tile.pixels[0], 255); // 0xF → 255
        assert_eq!(tile.pixels[1], 204); // 0xC → 204
    }

    #[test]
    fn decode_1bpp_tile() {
        let format = TileFormat { width: 8, height: 8, bpp: 1 };
        assert_eq!(format.tile_bytes(), 8);

        let mut data = vec![0u8; 8];
        data[0] = 0b10100000;
        let tile = decode_tile(&data, format);
        assert_eq!(tile.pixels[0], 255);
        assert_eq!(tile.pixels[1], 0);
        assert_eq!(tile.pixels[2], 255);
    }
}

//! `zone-compare` 커맨드: JP vs KR FONT16B.CEL 존별 비교 PNG 생성.
//!
//! font-dump와 동일한 렌더링 파이프라인 사용:
//! decode_tiles → remap_bg_indices → interleave_halves → combine_2x2/2x1 → render_grid_png

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use wakuwaku_puyo::compression;
use wakuwaku_puyo::font::{self, grid::GridConfig, tile::DecodedTile};
use wakuwaku_puyo::pipeline;

/// 존별 렌더링 설정.
struct ZoneDef {
    name: &'static str,
    start_tile: usize,
    count: usize,
    /// 인터리브 파라미터 (group, half, block). None이면 인터리브 없음.
    interleave: Option<(usize, usize, usize)>,
    /// 인터리브 후 결합 모드: "2x2" = 16×16, "2x1" = 8×16, None = 결합 없음
    combine: Option<&'static str>,
    /// 그리드 열 수 (결합 후 글리프 기준)
    cols: usize,
}

const ZONES: &[ZoneDef] = &[
    // Zone A: 8×8 기본 타일, 결합/인터리브 없음
    ZoneDef {
        name: "zone_a",
        start_tile: 2,
        count: 126,
        interleave: None,
        combine: None,
        cols: 16,
    },
    // Zone B Block 0: 8×16 (2x1 결합, 인터리브 group=1)
    ZoneDef {
        name: "zone_b0",
        start_tile: 128,
        count: 128,
        interleave: Some((1, 64, 128)),
        combine: Some("2x1"),
        cols: 16,
    },
    // Zone B Block 1-4: 16×16 인터리브 (group=2)
    ZoneDef {
        name: "zone_b1234",
        start_tile: 256,
        count: 512,
        interleave: Some((2, 64, 128)),
        combine: Some("2x2"),
        cols: 16,
    },
    // Zone C: 16×16 인터리브 (group=2)
    ZoneDef {
        name: "zone_c",
        start_tile: 768,
        count: 3312,
        interleave: Some((2, 64, 128)),
        combine: Some("2x2"),
        cols: 32,
    },
];

const TILE_FORMAT: font::TileFormat = font::TileFormat {
    width: 8,
    height: 8,
    bpp: 4,
};

/// BG 인덱스 리매핑 (팔레트 0=투명, 12=대사창 파란색 → 배경색으로)
const BG_INDICES: &[u8] = &[0, 12];

/// 타일 데이터 → 렌더링 가능한 글리프 목록 (font-dump 파이프라인 재현)
fn process_tiles(
    data: &[u8],
    zone: &ZoneDef,
) -> Vec<DecodedTile> {
    let tile_bytes = TILE_FORMAT.tile_bytes();
    let start = zone.start_tile * tile_bytes;
    let slice = &data[start..start + zone.count * tile_bytes];

    let mut tiles = font::decode_tiles(slice, TILE_FORMAT, zone.count);

    // BG 인덱스 리매핑 (투명/대사창 배경 → 0)
    font::remap_bg_indices(&mut tiles, BG_INDICES, TILE_FORMAT.bpp, 0);

    // 인터리브 (16×16/8×16 배치 재정렬)
    if let Some((group, half, block)) = zone.interleave {
        tiles = font::interleave_halves(tiles, group, half, block);
    }

    // 타일 결합 (8×8 → 16×16 등)
    match zone.combine {
        Some("2x2") => font::combine_2x2(&tiles),
        Some("2x1") => font::combine_2x1(&tiles),
        Some("1x2") => font::combine_1x2(&tiles),
        _ => tiles,
    }
}

/// JP/KR 이미지를 상하로 결합 (JP 위, KR 아래, 구분선 포함).
fn combine_vertical(jp_png: &[u8], kr_png: &[u8], separator_height: usize) -> Vec<u8> {
    use png::Decoder;
    use std::io::Cursor;

    let decode_png = |data: &[u8]| -> (usize, usize, Vec<u8>) {
        let decoder = Decoder::new(Cursor::new(data));
        let mut reader = decoder.read_info().unwrap();
        let info = reader.info().clone();
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
        let frame = reader.next_frame(&mut buf).unwrap();
        buf.truncate(frame.buffer_size());
        (info.width as usize, info.height as usize, buf)
    };

    let (w1, h1, px1) = decode_png(jp_png);
    let (w2, h2, px2) = decode_png(kr_png);
    let w = w1.max(w2);
    let total_h = h1 + separator_height + h2;

    // 구분선 = 빨간 계열 (밝은 회색으로 눈에 띄게)
    let mut combined = vec![80u8; w * total_h];

    for y in 0..h1 {
        for x in 0..w1 {
            combined[y * w + x] = px1[y * w1 + x];
        }
    }
    let offset = h1 + separator_height;
    for y in 0..h2 {
        for x in 0..w2 {
            combined[(offset + y) * w + x] = px2[y * w2 + x];
        }
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w as u32, total_h as u32);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&combined).unwrap();
    }
    out
}

pub fn cmd_zone_compare(rom: &Path, output_dir: &Path) -> Result<()> {
    eprintln!("=== Zone Compare: JP vs KR ===\n");

    // 1. 원본 ROM에서 JP FONT16B.CEL 추출 + 해제
    let (jp_disc, jp_iso, _) = pipeline::load_disc(rom)?;
    let jp_entry = jp_iso.find_file(&jp_disc, "FONT16B.CEL")?
        .context("FONT16B.CEL을 찾을 수 없음")?;
    let jp_compressed = jp_iso.extract_file(&jp_disc, &jp_entry)?;
    let jp_data = compression::decompress(&jp_compressed)?;
    eprintln!("  JP: {} bytes", jp_data.len());

    // 2. 패치된 ROM에서 KR FONT16B.CEL
    let patched_rom = output_dir.parent().unwrap_or(Path::new(".")).join("patched.bin");
    let kr_data = if patched_rom.exists() {
        let (kr_disc, kr_iso, _) = pipeline::load_disc(&patched_rom)?;
        let kr_entry = kr_iso.find_file(&kr_disc, "FONT16B.CEL")?
            .context("패치 ROM에서 FONT16B.CEL을 찾을 수 없음")?;
        let kr_compressed = kr_iso.extract_file(&kr_disc, &kr_entry)?;
        let kr_full = compression::decompress(&kr_compressed)?;
        // diff 데이터 제외, 원본 크기만
        kr_full[..jp_data.len().min(kr_full.len())].to_vec()
    } else {
        eprintln!("  ⚠ out/patched.bin 없음 — 빌드를 먼저 실행하세요");
        return Ok(());
    };
    eprintln!("  KR: {} bytes\n", kr_data.len());

    fs::create_dir_all(output_dir)?;

    for zone in ZONES {
        let tile_bytes = TILE_FORMAT.tile_bytes();
        let end = zone.start_tile * tile_bytes + zone.count * tile_bytes;
        if end > jp_data.len() || end > kr_data.len() {
            eprintln!("  {} — 범위 초과, 건너뜀", zone.name);
            continue;
        }

        let jp_glyphs = process_tiles(&jp_data, zone);
        let kr_glyphs = process_tiles(&kr_data, zone);

        let config = GridConfig {
            cols: zone.cols,
            scale: 3,
            pad_h: 1,
            pad_v: 1,
            bg_color: 30,
            checker_color: Some(50),
        };

        let jp_png = font::grid::render_grid_png(&jp_glyphs, &config)?;
        let kr_png = font::grid::render_grid_png(&kr_glyphs, &config)?;

        if jp_png.is_empty() || kr_png.is_empty() {
            continue;
        }

        let combined = combine_vertical(&jp_png, &kr_png, 6);

        let out_path = output_dir.join(format!("{}.png", zone.name));
        fs::write(&out_path, &combined)?;
        eprintln!("  {} — {}글리프 → {}", zone.name, jp_glyphs.len(), out_path.display());
    }

    eprintln!("\n완료: {}", output_dir.display());
    Ok(())
}

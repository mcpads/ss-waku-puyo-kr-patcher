use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use wakuwaku_puyo::font;
use wakuwaku_puyo::font::korean;

/// `font-dump` 커맨드 인수 구조체.
pub(crate) struct FontDumpArgs {
    pub input: PathBuf,
    pub output: PathBuf,
    pub tile_width: usize,
    pub tile_height: usize,
    pub bpp: usize,
    pub cols: usize,
    pub scale: usize,
    pub padding: usize,
    pub padding_h: Option<usize>,
    pub skip: usize,
    pub count: usize,
    pub combine_2x2: bool,
    pub combine_1x2: bool,
    pub combine_2x1: bool,
    pub combine_wxh: Option<String>,
    pub interleave: bool,
    pub interleave_group: usize,
    pub interleave_half: usize,
    pub interleave_block: usize,
    pub batch_size: usize,
    pub checker: Option<u8>,
    pub indexed: bool,
    pub label_start: Option<usize>,
    pub bg_index: Vec<u8>,
}

pub(crate) fn cmd_font_dump(args: &FontDumpArgs) -> Result<()> {
    let data = fs::read(&args.input).context("Failed to read input file")?;

    let format = font::TileFormat {
        width: args.tile_width,
        height: args.tile_height,
        bpp: args.bpp,
    };

    let tile_bytes = format.tile_bytes();
    let max_tiles = data.len() / tile_bytes;

    let start = args.skip.min(max_tiles);
    let num_tiles = if args.count == 0 {
        max_tiles - start
    } else {
        args.count.min(max_tiles - start)
    };

    let tile_data = &data[start * tile_bytes..];
    let mut raw_tiles = font::decode_tiles(tile_data, format, num_tiles);
    if !args.bg_index.is_empty() {
        font::remap_bg_indices(&mut raw_tiles, &args.bg_index, args.bpp, 0);
    }
    let tiles = if args.interleave {
        font::interleave_halves(raw_tiles, args.interleave_group, args.interleave_half, args.interleave_block)
    } else {
        raw_tiles
    };

    let parsed_combine: Option<(usize, usize)> = args.combine_wxh.as_deref().and_then(|s| {
        let parts: Vec<&str> = s.split('x').collect();
        if parts.len() == 2 {
            Some((parts[0].parse().ok()?, parts[1].parse().ok()?))
        } else {
            None
        }
    });

    let render_tiles;
    let effective_tiles: &[font::DecodedTile];
    let tiles_per_glyph: usize;

    if let Some((w, h)) = parsed_combine {
        render_tiles = font::combine_nxm(&tiles, w, h);
        effective_tiles = &render_tiles;
        tiles_per_glyph = w * h;
    } else if args.combine_2x2 {
        render_tiles = font::combine_2x2(&tiles);
        effective_tiles = &render_tiles;
        tiles_per_glyph = 4;
    } else if args.combine_1x2 {
        render_tiles = font::combine_1x2(&tiles);
        effective_tiles = &render_tiles;
        tiles_per_glyph = 2;
    } else if args.combine_2x1 {
        render_tiles = font::combine_2x1(&tiles);
        effective_tiles = &render_tiles;
        tiles_per_glyph = 2;
    } else {
        effective_tiles = &tiles;
        tiles_per_glyph = 1;
    }

    let config = font::GridConfig {
        cols: args.cols,
        scale: args.scale,
        pad_h: args.padding_h.unwrap_or(args.padding),
        pad_v: args.padding,
        bg_color: 32,
        checker_color: args.checker,
    };

    if args.batch_size == 0 {
        let png_data = if args.indexed {
            let (start_idx, stride) = match args.label_start {
                Some(ls) => (ls, 1),
                None => (args.skip, tiles_per_glyph),
            };
            font::render_grid_png_indexed(effective_tiles, &config, start_idx, stride)?
        } else {
            font::render_grid_png(effective_tiles, &config)?
        };

        if let Some(parent) = args.output.parent() {
            fs::create_dir_all(parent).context("Failed to create output directory")?;
        }
        fs::write(&args.output, &png_data).context("Failed to write PNG")?;

        let combine_label = if args.combine_2x2 {
            ", 2x2 combined"
        } else if args.combine_1x2 {
            ", 1x2 combined"
        } else if args.combine_2x1 {
            ", 2x1 combined"
        } else if parsed_combine.is_some() {
            ", NxM combined"
        } else {
            ""
        };

        println!(
            "Rendered {} glyphs from {} tiles ({}x{} {}bpp, skip={}{}) -> {} ({} bytes)",
            effective_tiles.len(),
            tiles.len(),
            args.tile_width,
            args.tile_height,
            args.bpp,
            args.skip,
            combine_label,
            args.output.display(),
            png_data.len()
        );
    } else {
        let prefix = args.output
            .to_string_lossy()
            .strip_suffix(".png")
            .unwrap_or(&args.output.to_string_lossy())
            .to_string();

        if let Some(parent) = args.output.parent() {
            fs::create_dir_all(parent).context("Failed to create output directory")?;
        }

        let total = effective_tiles.len();
        let mut batch_start = 0;
        let mut file_count = 0;

        while batch_start < total {
            let batch_end = (batch_start + args.batch_size).min(total);
            let batch_tiles = &effective_tiles[batch_start..batch_end];

            let png_data =
                font::render_grid_png_with_labels(batch_tiles, &config, batch_start)?;

            let filename = format!(
                "{}_{:04}-{:04}.png",
                prefix,
                batch_start,
                batch_end - 1
            );
            fs::write(&filename, &png_data)
                .with_context(|| format!("Failed to write {}", filename))?;

            println!(
                "  Batch: glyphs {:04}-{:04} -> {} ({} bytes)",
                batch_start,
                batch_end - 1,
                filename,
                png_data.len()
            );

            batch_start = batch_end;
            file_count += 1;
        }

        println!(
            "Rendered {} glyphs in {} files ({}x{} {}bpp, skip={}, batch={})",
            effective_tiles.len(),
            file_count,
            args.tile_width,
            args.tile_height,
            args.bpp,
            args.skip,
            args.batch_size
        );
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// font-compare: 폰트 후보 비교 그리드
// ---------------------------------------------------------------------------

/// 폰트 디렉토리에서 TTF/OTF 파일을 재귀적으로 수집하고,
/// 패밀리별로 대표 1개를 선택.
fn collect_font_candidates(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut fonts: Vec<(String, PathBuf)> = Vec::new();
    collect_fonts_recursive(dir, &mut fonts)?;
    fonts.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(fonts)
}

fn collect_fonts_recursive(dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_fonts_recursive(&path, out)?;
        } else if let Some(ext) = path.extension() {
            let ext_lower = ext.to_string_lossy().to_ascii_lowercase();
            if ext_lower == "ttf" || ext_lower == "otf" {
                let stem = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                out.push((stem, path));
            }
        }
    }
    Ok(())
}

/// 대표 폰트 선별 (패밀리당 1개, 적합한 웨이트 우선)
fn select_representative_fonts(all: &[(String, PathBuf)]) -> Vec<(String, PathBuf)> {
    // 우선순위: Regular > Medium > Bold > Light > 나머지
    // ko > 언어 없음 > ja
    let preferred: &[(&str, &str)] = &[
        // (식별자, 표시 이름)
        ("ark-pixel-16px-proportional-ko", "ArkPixel16"),
        ("ark-pixel-16px-monospaced-ko", "ArkPixel16Mono"),
        ("dalmoori", "dalmoori"),
        ("Galmuri11.", "Galmuri11"),  // dot to avoid matching Bold/Condensed
        ("Galmuri14.", "Galmuri14"),
        ("neodgm.", "neodgm"),
        ("NeoDunggeunmoPro", "neodgm-pro"),
        ("BMJUA", "BMJUA"),
        ("DNFBitBitv2", "DNF BitBit"),
        ("DNFForgedBlade-Medium", "DNF Forged-M"),
        ("Jalnan2TTF", "Jalnan2"),
        ("Mabinogi_Classic_TTF", "Mabinogi"),
        ("Mulmaru.ttf", "Mulmaru"),
        ("MulmaruMono", "MulmaruMono"),
        ("Bazzi.ttf", "Bazzi"),
        ("NEXONLv1GothicRegular", "Lv1 Gothic"),
        ("NEXONLv1GothicBold", "Lv1 Gothic-B"),
        ("NEXON Lv2 Gothic Medium", "Lv2 Gothic-M"),
        ("Maplestory Bold", "Maplestory-B"),
        ("Maplestory Light", "Maplestory-L"),
        ("NEXON Football Gothic B", "Football-B"),
        ("NEXON_Warhaven_Regular", "Warhaven"),
        ("ONE Mobile POP.ttf", "ONE MobilePOP"),
    ];

    let mut result = Vec::new();
    for &(pattern, label) in preferred {
        // 파일명 또는 경로에 패턴 포함하는 첫 번째 매치
        if let Some((_, path)) = all.iter().find(|(_, p)| {
            let s = p.to_string_lossy();
            s.contains(pattern)
        }) {
            result.push((label.to_string(), path.clone()));
        }
    }
    result
}

/// 게임 렌더링 파이프라인으로 폰트 비교 그리드 PNG 생성.
pub(crate) fn cmd_font_compare(
    fonts_dir: &Path,
    output: &Path,
    sizes_str: &str,
    scale: usize,
) -> Result<()> {
    let sizes: Vec<f32> = sizes_str
        .split(',')
        .map(|s| s.trim().parse::<f32>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("사이즈 파싱 실패")?;

    let sample_chars: Vec<char> = "가나다라한글뿌요던전".chars().collect();
    let num_cols = sample_chars.len();
    let cell = 16usize; // 16×16 렌더링 캔버스

    // 폰트 수집 + 선별
    let all_fonts = collect_font_candidates(fonts_dir)?;
    eprintln!("전체 폰트 파일: {}개", all_fonts.len());

    let fonts = select_representative_fonts(&all_fonts);
    eprintln!("선별된 폰트: {}개", fonts.len());

    // 행: (label, font_data, size)
    let mut rows: Vec<(String, Vec<[u8; 256]>)> = Vec::new();

    for (label, path) in &fonts {
        let font_data = fs::read(path)
            .with_context(|| format!("폰트 읽기 실패: {}", path.display()))?;
        let font_obj = match korean::load_font(&font_data) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("  건너뜀: {} ({})", label, e);
                continue;
            }
        };

        for &sz in &sizes {
            let row_label = format!("{} {:.0}px", label, sz);
            let mut glyphs: Vec<[u8; 256]> = Vec::new();

            for &ch in &sample_chars {
                let coverage = korean::render_glyph(&font_obj, ch, sz);
                let palette =
                    korean::coverage_to_palette(&coverage, korean::RenderMode::Outline);
                let display = palette_to_game_display(&palette);
                glyphs.push(display);
            }
            rows.push((row_label, glyphs));
        }
    }

    if rows.is_empty() {
        anyhow::bail!("렌더링할 폰트가 없습니다");
    }

    // 라벨 폰트 로드 (neodgm — 작은 사이즈에서도 선명한 픽셀폰트)
    let label_font_path = fonts_dir.join("neodgm/neodgm.ttf");
    let label_font_data = fs::read(&label_font_path)
        .with_context(|| format!("라벨 폰트 읽기 실패: {}", label_font_path.display()))?;
    let label_font = fontdue::Font::from_bytes(
        label_font_data.as_slice(),
        fontdue::FontSettings::default(),
    )
    .map_err(|e| anyhow::anyhow!("라벨 폰트 로드 실패: {}", e))?;
    let label_size = (scale * 3).max(10) as f32; // scale에 비례하는 라벨 크기

    // 라벨 최대 폭 측정
    let label_w = {
        let max_label_px: usize = rows
            .iter()
            .map(|(label, _)| measure_text_width(&label_font, label, label_size))
            .max()
            .unwrap_or(100);
        max_label_px + scale * 4 // 좌우 여백
    };

    let pad = scale / 2 + 1;
    let cell_s = cell * scale;
    let row_h = cell_s + pad;
    let img_w = label_w + (cell_s + pad) * num_cols + pad;
    let img_h = row_h * rows.len() + pad;
    let bg_gray = 50u8; // 게임 대사창 배경에 가까운 어두운 회색
    let mut img = vec![bg_gray; img_w * img_h];

    for (row_idx, (label, glyphs)) in rows.iter().enumerate() {
        let y_off = pad + row_idx * row_h;

        // fontdue로 라벨 텍스트 렌더링
        let label_y = y_off + (cell_s.saturating_sub(label_size as usize)) / 2;
        render_text_into(&mut img, img_w, scale, label_y, &label_font, label, label_size, 200);

        // 글리프 셀
        for (col_idx, display) in glyphs.iter().enumerate() {
            let x_off = label_w + pad + col_idx * (cell_s + pad);
            for py in 0..cell {
                for px in 0..cell {
                    let val = display[py * cell + px];
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let ix = x_off + px * scale + sx;
                            let iy = y_off + py * scale + sy;
                            if ix < img_w && iy < img_h {
                                img[iy * img_w + ix] = val;
                            }
                        }
                    }
                }
            }
        }
    }

    // PNG 출력
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = fs::File::create(output)?;
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, img_w as u32, img_h as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&img)?;

    println!("=== 폰트 비교 그리드: {} ===", output.display());
    println!("샘플: {}", sample_chars.iter().collect::<String>());
    println!("사이즈: {:?}", sizes);
    println!("총 {} 행 × {} 글리프, {}×{}px", rows.len(), num_cols, img_w, img_h);

    Ok(())
}

/// 게임 실제 색상에 가깝게 팔레트 → 그레이스케일 변환.
/// 원본: 12=파란배경, 1=검정윤곽, 7=흰채움, 2-6=AA
fn palette_to_game_display(palette: &[u8; 256]) -> [u8; 256] {
    // 게임 팔레트를 그레이스케일로 근사
    const LUT: [u8; 16] = [
        50,  // 0: transparent → 배경색
        0,   // 1: 윤곽 (검정)
        60,  // 2: AA
        100, // 3: AA
        140, // 4: AA
        190, // 5: AA
        230, // 6: AA
        255, // 7: 채움 (흰색)
        50,  // 8: unused → 배경
        50,  // 9: unused
        50,  // 10: unused
        50,  // 11: unused
        50,  // 12: 배경 (게임에서 파란색)
        50,  // 13: unused
        50,  // 14: unused
        50,  // 15: unused
    ];
    let mut display = [0u8; 256];
    for (i, &idx) in palette.iter().enumerate() {
        display[i] = LUT[(idx & 0xF) as usize];
    }
    display
}

/// fontdue로 텍스트의 픽셀 폭 측정
fn measure_text_width(font: &fontdue::Font, text: &str, size: f32) -> usize {
    let mut x = 0i32;
    for ch in text.chars() {
        let (metrics, _) = font.rasterize(ch, size);
        x += metrics.advance_width as i32;
    }
    x.max(0) as usize
}

/// fontdue로 텍스트를 이미지 버퍼에 렌더링
#[allow(clippy::too_many_arguments)]
fn render_text_into(
    img: &mut [u8],
    img_w: usize,
    x_start: usize,
    y_start: usize,
    font: &fontdue::Font,
    text: &str,
    size: f32,
    color: u8,
) {
    let lm = font.horizontal_line_metrics(size);
    let ascent = lm.map(|m| m.ascent as i32).unwrap_or(size as i32);

    let mut cursor_x = x_start as i32;
    for ch in text.chars() {
        let (metrics, raster) = font.rasterize(ch, size);
        if metrics.width > 0 && metrics.height > 0 {
            let gx = cursor_x + metrics.xmin;
            let gy = y_start as i32 + ascent - metrics.ymin - metrics.height as i32;
            for row in 0..metrics.height {
                for col in 0..metrics.width {
                    let coverage = raster[row * metrics.width + col];
                    if coverage > 32 {
                        let px = gx + col as i32;
                        let py = gy + row as i32;
                        if px >= 0 && py >= 0 {
                            let px = px as usize;
                            let py = py as usize;
                            if px < img_w {
                                let idx = py * img_w + px;
                                if idx < img.len() {
                                    // alpha blend
                                    let alpha = coverage as u32;
                                    let bg = img[idx] as u32;
                                    img[idx] =
                                        ((bg * (255 - alpha) + color as u32 * alpha) / 255) as u8;
                                }
                            }
                        }
                    }
                }
            }
        }
        cursor_x += metrics.advance_width as i32;
    }
}

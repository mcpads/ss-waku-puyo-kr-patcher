use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use wakuwaku_puyo::compression;
use wakuwaku_puyo::disc::{DiscImage, Iso9660};

// ===== 타일맵 상수 =====
const TILEMAP_W: usize = 64; // MAP 너비 (타일 단위)
const TILE_SIZE: usize = 8;  // 타일 픽셀 크기
const TILE_BYTES_8BPP: usize = TILE_SIZE * TILE_SIZE; // 64 bytes

/// 비트맵을 그레이스케일 픽셀 행 배열로 변환 (4bpp/8bpp 지원).
fn render_bitmap(data: &[u8], width: usize, bpp: usize) -> Vec<Vec<u8>> {
    let bpr = match bpp {
        4 => width / 2,
        8 => width,
        _ => width / 2,
    };
    if bpr == 0 {
        return Vec::new();
    }
    let rows = data.len() / bpr;
    let mut pixels = Vec::with_capacity(rows);
    for y in 0..rows {
        let mut row = Vec::with_capacity(width);
        for x in 0..bpr {
            let byte = data[y * bpr + x];
            match bpp {
                4 => {
                    row.push(((byte >> 4) & 0xF) * 17);
                    row.push((byte & 0xF) * 17);
                }
                8 => {
                    row.push(byte);
                }
                _ => {
                    row.push(((byte >> 4) & 0xF) * 17);
                    row.push((byte & 0xF) * 17);
                }
            }
        }
        pixels.push(row);
    }
    pixels
}

/// 그레이스케일 PNG 저장 (scale 배율 적용).
fn write_png(path: &Path, pixels: &[Vec<u8>], width: usize, scale: usize) -> Result<()> {
    let sw = width * scale;
    let sh = pixels.len() * scale;

    let file = std::fs::File::create(path)
        .with_context(|| format!("PNG 파일 생성 실패: {}", path.display()))?;
    let w = &mut std::io::BufWriter::new(file);

    let mut encoder = png::Encoder::new(w, sw as u32, sh as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .context("PNG 헤더 쓰기 실패")?;

    let mut img_data = Vec::with_capacity(sw * sh);
    for y in 0..sh {
        let src_y = y / scale;
        for x in 0..sw {
            let src_x = x / scale;
            img_data.push(pixels[src_y][src_x]);
        }
    }
    writer
        .write_image_data(&img_data)
        .context("PNG 데이터 쓰기 실패")?;
    Ok(())
}

/// ROM에서 파일 추출 + CNX 해제.
fn extract_from_rom(rom_path: &Path, filename: &str, label: &str) -> Result<Vec<u8>> {
    let disc = DiscImage::from_bin_file(rom_path)
        .with_context(|| format!("{} ROM 로드 실패: {}", label, rom_path.display()))?;
    let iso = Iso9660::parse(&disc)
        .with_context(|| format!("{} ISO 9660 파싱 실패", label))?;
    let entry = iso
        .find_file(&disc, filename)?
        .with_context(|| format!("{} ROM에 {} 없음", label, filename))?;
    let raw = iso.extract_file(&disc, &entry)?;
    maybe_decompress(&raw, label)
}

/// SSP 아카이브에서 파일 추출 (unzip 사용).
fn extract_from_ssp(ssp_path: &Path, filename: &str) -> Result<Vec<u8>> {
    let temp_dir = std::env::temp_dir().join("wakupuyo_ssp");
    std::fs::create_dir_all(&temp_dir)?;

    for suffix in &["._RPL", "._DFR"] {
        let entry_name = format!("{}{}", filename, suffix);
        let output = Command::new("unzip")
            .args([
                "-o",
                "-qq",
                ssp_path.to_str().unwrap(),
                &entry_name,
                "-d",
                temp_dir.to_str().unwrap(),
            ])
            .output()
            .context("unzip 실행 실패")?;

        let extracted_path = temp_dir.join(&entry_name);
        if extracted_path.exists() {
            let data = std::fs::read(&extracted_path)?;
            let _ = std::fs::remove_file(&extracted_path);
            println!(
                "  SSP 추출: {} ({} bytes, 타입: {})",
                entry_name,
                data.len(),
                suffix.trim_start_matches("._")
            );
            return Ok(data);
        }
        let _ = output;
    }

    bail!("SSP에 {} 파일 없음 (_RPL/_DFR 모두 없음)", filename);
}

/// 데이터가 CNX이면 해제, 아니면 원본 반환.
fn maybe_decompress(data: &[u8], label: &str) -> Result<Vec<u8>> {
    if compression::is_cnx(data) {
        let header = compression::parse_header(data)?;
        let dec = compression::decompress(data)
            .with_context(|| format!("{} CNX 해제 실패", label))?;
        println!(
            "  {} CNX 해제: {} → {} bytes (subtype: {})",
            label,
            data.len(),
            dec.len(),
            String::from_utf8_lossy(&header.subtype)
        );
        Ok(dec)
    } else {
        println!("  {} 비압축: {} bytes", label, data.len());
        Ok(data.to_vec())
    }
}

/// CEL+MAP 타일맵을 조립하여 픽셀 이미지로 변환.
/// MAP: BE u16 × 64×64. 엔트리 값 >> 1 = 타일 인덱스. CEL: 8bpp 8×8 타일.
/// 반환: (pixels, img_width, img_height)
fn assemble_tilemap(cel: &[u8], map: &[u8]) -> Result<(Vec<Vec<u8>>, usize, usize)> {
    if map.len() < TILEMAP_W * TILEMAP_W * 2 {
        bail!("MAP 크기 부족: {} bytes (최소 {})", map.len(), TILEMAP_W * TILEMAP_W * 2);
    }

    // BE u16으로 파싱
    let mut words = vec![0u16; TILEMAP_W * TILEMAP_W];
    for i in 0..words.len() {
        words[i] = u16::from_be_bytes([map[i * 2], map[i * 2 + 1]]);
    }

    // 사용 영역 자동 감지: non-zero 엔트리의 최대 x, y
    let mut max_tx = 0usize;
    let mut max_ty = 0usize;
    for ty in 0..TILEMAP_W {
        for tx in 0..TILEMAP_W {
            if words[ty * TILEMAP_W + tx] != 0 {
                max_tx = max_tx.max(tx);
                max_ty = max_ty.max(ty);
            }
        }
    }
    let use_w = max_tx + 1;
    let use_h = max_ty + 1;
    let img_w = use_w * TILE_SIZE;
    let img_h = use_h * TILE_SIZE;

    println!("  타일맵: {}×{} 타일 사용 → {}×{} px", use_w, use_h, img_w, img_h);
    println!("  CEL: {} bytes, {} 타일 (8bpp)", cel.len(), cel.len() / TILE_BYTES_8BPP);

    let mut pixels = vec![vec![0u8; img_w]; img_h];

    for ty in 0..use_h {
        for tx in 0..use_w {
            let word = words[ty * TILEMAP_W + tx];
            let tile_idx = (word >> 1) as usize;
            let offset = tile_idx * TILE_BYTES_8BPP;
            if offset + TILE_BYTES_8BPP > cel.len() {
                continue;
            }
            for py in 0..TILE_SIZE {
                for px in 0..TILE_SIZE {
                    let byte = cel[offset + py * TILE_SIZE + px];
                    pixels[ty * TILE_SIZE + py][tx * TILE_SIZE + px] = byte;
                }
            }
        }
    }

    Ok((pixels, img_w, img_h))
}

/// CEL 파일명에서 MAP 파일명 유도 (BOAD_TD.CEL → BOAD_TD.MAP).
fn cel_to_map_filename(cel_filename: &str) -> String {
    if let Some(base) = cel_filename.strip_suffix(".CEL") {
        format!("{}.MAP", base)
    } else if let Some(base) = cel_filename.strip_suffix(".cel") {
        format!("{}.map", base)
    } else {
        format!("{}.MAP", cel_filename)
    }
}

/// ROM에서 CEL+MAP를 추출하고 타일맵 조립.
fn extract_tilemap_from_rom(rom_path: &Path, cel_filename: &str, label: &str) -> Result<Vec<Vec<u8>>> {
    let map_filename = cel_to_map_filename(cel_filename);
    println!("[{}] {} + {} 추출...", label, cel_filename, map_filename);
    let cel = extract_from_rom(rom_path, cel_filename, &format!("{}/CEL", label))?;
    let map = extract_from_rom(rom_path, &map_filename, &format!("{}/MAP", label))?;
    let (pixels, w, h) = assemble_tilemap(&cel, &map)?;
    println!("  조립 완료: {}×{} px", w, h);
    Ok(pixels)
}

/// SSP에서 CEL+MAP를 추출하고 타일맵 조립.
fn extract_tilemap_from_ssp(
    rom_path: &Path,
    ssp_path: &Path,
    cel_filename: &str,
) -> Result<Vec<Vec<u8>>> {
    let map_filename = cel_to_map_filename(cel_filename);

    // CEL: SSP에서 우선 시도, 없으면 ROM
    println!("[EN] {} + {} 추출...", cel_filename, map_filename);
    let cel_raw = match extract_from_ssp(ssp_path, cel_filename) {
        Ok(data) => maybe_decompress(&data, "EN/CEL")?,
        Err(_) => {
            println!("  SSP에 CEL 없음, ROM에서 추출");
            extract_from_rom(rom_path, cel_filename, "EN/CEL")?
        }
    };

    // MAP: SSP에서 우선 시도, 없으면 ROM
    let map_raw = match extract_from_ssp(ssp_path, &map_filename) {
        Ok(data) => maybe_decompress(&data, "EN/MAP")?,
        Err(_) => {
            println!("  SSP에 MAP 없음, ROM에서 추출");
            extract_from_rom(rom_path, &map_filename, "EN/MAP")?
        }
    };

    let (pixels, w, h) = assemble_tilemap(&cel_raw, &map_raw)?;
    println!("  조립 완료: {}×{} px", w, h);
    Ok(pixels)
}

/// 두 픽셀 이미지를 비교 PNG로 생성 (A | B | DIFF).
fn write_diff_png(
    a_pixels: &[Vec<u8>],
    b_pixels: &[Vec<u8>],
    out_path: &Path,
    scale: usize,
) -> Result<()> {
    let row_count = a_pixels.len().min(b_pixels.len());
    if row_count == 0 {
        bail!("비교할 행이 없음");
    }
    let width = a_pixels[0].len().min(b_pixels[0].len());
    let gap = 2;
    let combined_width = width * 3 + gap * 2;
    let mut combined = Vec::with_capacity(row_count);
    for y in 0..row_count {
        let mut row = Vec::with_capacity(combined_width);
        row.extend_from_slice(&a_pixels[y][..width]);
        row.extend(std::iter::repeat_n(80, gap));
        row.extend_from_slice(&b_pixels[y][..width]);
        row.extend(std::iter::repeat_n(80, gap));
        for x in 0..width {
            if a_pixels[y][x] != b_pixels[y][x] {
                row.push(255);
            } else {
                row.push(a_pixels[y][x] / 4);
            }
        }
        combined.push(row);
    }
    write_png(out_path, &combined, combined_width, scale)?;
    println!("  → {}", out_path.display());
    Ok(())
}

/// "0xAAAA-0xBBBB" 또는 "0xAAAA+LEN" 형식 파싱.
fn parse_range(s: &str) -> Result<(usize, usize)> {
    if let Some((a, b)) = s.split_once('-') {
        let start = parse_hex_or_dec(a.trim())?;
        let end = parse_hex_or_dec(b.trim())?;
        Ok((start, end))
    } else if let Some((a, b)) = s.split_once('+') {
        let start = parse_hex_or_dec(a.trim())?;
        let len = parse_hex_or_dec(b.trim())?;
        Ok((start, start + len))
    } else {
        bail!("범위 형식 오류: '{}' (0xAAAA-0xBBBB 또는 0xAAAA+LEN)", s);
    }
}

fn parse_hex_or_dec(s: &str) -> Result<usize> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).with_context(|| format!("hex 파싱 실패: {}", s))
    } else {
        s.parse::<usize>()
            .with_context(|| format!("숫자 파싱 실패: {}", s))
    }
}

/// 두 ROM에서 파일을 추출하여 비교 PNG 생성.
/// filename_b가 filename과 다르면 서로 다른 파일을 비교.
/// tilemap=true이면 CEL+MAP 타일맵 모드.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cmd_spr_diff(
    rom_a: &Path,
    rom_b: &Path,
    filename_a: &str,
    filename_b: &str,
    widths: &[usize],
    output_dir: &Path,
    scale: usize,
    range: Option<&str>,
    label_a: &str,
    label_b: &str,
    bpp: usize,
    tilemap: bool,
) -> Result<()> {
    // 폴더명: 두 파일이 같으면 base, 다르면 "a_vs_b"
    let base_a = filename_a.rsplit('.').next_back().unwrap_or(filename_a).to_ascii_lowercase();
    let base_b = filename_b.rsplit('.').next_back().unwrap_or(filename_b).to_ascii_lowercase();
    let folder_name = if base_a == base_b {
        base_a.clone()
    } else {
        format!("{}_vs_{}", base_a, base_b)
    };

    let output_dir = output_dir.join(&folder_name);
    std::fs::create_dir_all(&output_dir)?;

    // ===== 타일맵 모드 =====
    if tilemap {
        println!("=== SPR Diff (Tilemap): {} vs {} ===\n", filename_a, filename_b);
        let pixels_a = extract_tilemap_from_rom(rom_a, filename_a, label_a)?;
        let pixels_b = extract_tilemap_from_rom(rom_b, filename_b, label_b)?;
        let out_path = output_dir.join(format!("{}_tilemap.png", folder_name));
        write_diff_png(&pixels_a, &pixels_b, &out_path, scale)?;
        return Ok(());
    }

    // ===== A 추출 =====
    println!("=== SPR Diff: {} vs {} ===\n", filename_a, filename_b);
    println!("[{}] {} 추출...", label_a, filename_a);
    let data_a = extract_from_rom(rom_a, filename_a, label_a)?;

    // ===== B 추출 =====
    println!("\n[{}] {} 추출...", label_b, filename_b);
    let data_b = extract_from_rom(rom_b, filename_b, label_b)?;

    // ===== 범위 적용 =====
    let (slice_a, slice_b, range_suffix) = if let Some(range_str) = range {
        let (start, end) = parse_range(range_str)?;
        let end_a = end.min(data_a.len());
        let end_b = end.min(data_b.len());
        println!(
            "\n  범위: 0x{:04X}-0x{:04X} ({} bytes)",
            start,
            end,
            end - start
        );
        (
            &data_a[start..end_a],
            &data_b[start..end_b],
            format!("_0x{:04X}", start),
        )
    } else {
        (&data_a[..], &data_b[..], String::new())
    };

    // ===== Diff 통계 =====
    println!("\n=== Diff 통계 ===");
    println!("  {}: {} bytes", label_a, slice_a.len());
    println!("  {}: {} bytes", label_b, slice_b.len());

    let min_len = slice_a.len().min(slice_b.len());
    let diff_count: usize = slice_a[..min_len]
        .iter()
        .zip(&slice_b[..min_len])
        .filter(|(a, b)| a != b)
        .count()
        + slice_a.len().abs_diff(slice_b.len());
    let max_len = slice_a.len().max(slice_b.len());
    if max_len > 0 {
        println!(
            "  변경 바이트: {} / {} ({:.1}%)",
            diff_count,
            max_len,
            diff_count as f64 / max_len as f64 * 100.0
        );
    }

    // Diff 클러스터 분석
    let clusters = find_diff_clusters(slice_a, slice_b, 32);
    println!("  Diff 클러스터 (gap>32): {}", clusters.len());

    // ===== 각 width로 PNG 생성 =====
    for &width in widths {
        println!("\n=== width={} ===", width);
        let bpr = match bpp { 8 => width, _ => width / 2 };
        if bpr == 0 {
            println!("  width가 너무 작음, 스킵");
            continue;
        }
        let rows = min_len / bpr;
        let remainder = min_len % bpr;
        println!("  bpr={}, rows={}, remainder={}", bpr, rows, remainder);

        let a_pixels = render_bitmap(slice_a, width, bpp);
        let b_pixels = render_bitmap(slice_b, width, bpp);
        let row_count = a_pixels.len().min(b_pixels.len());

        // A | gap | B | gap | DIFF
        let gap = 2;
        let combined_width = width * 3 + gap * 2;
        let mut combined = Vec::with_capacity(row_count);
        for y in 0..row_count {
            let mut row = Vec::with_capacity(combined_width);
            row.extend_from_slice(&a_pixels[y]);
            row.extend(std::iter::repeat_n(80, gap));
            row.extend_from_slice(&b_pixels[y]);
            row.extend(std::iter::repeat_n(80, gap));
            for x in 0..width {
                if a_pixels[y][x] != b_pixels[y][x] {
                    row.push(255);
                } else {
                    row.push(a_pixels[y][x] / 4);
                }
            }
            combined.push(row);
        }

        let out_path = output_dir.join(format!(
            "{}{}_w{}.png",
            folder_name, range_suffix, width
        ));
        write_png(&out_path, &combined, combined_width, scale)?;
        println!("  → {}", out_path.display());

        // 클러스터별 행 범위 출력
        if !clusters.is_empty() {
            println!("\n  Diff 구간 (width={} 기준):", width);
            for (i, &(start, end)) in clusters.iter().enumerate() {
                let row_start = start / bpr;
                let row_end = end.div_ceil(bpr);
                let span_bytes = end - start;
                println!(
                    "    #{:2}: offset 0x{:04X}-0x{:04X} ({:5} bytes) → row {:4}-{:4}",
                    i, start, end, span_bytes, row_start, row_end,
                );
            }
        }
    }

    Ok(())
}

/// SSP 기반 비교 (ROM + SSP → 추출 후 비교).
#[allow(clippy::too_many_arguments)]
pub(crate) fn cmd_spr_diff_ssp(
    rom_path: &Path,
    ssp_path: &Path,
    filename: &str,
    widths: &[usize],
    output_dir: &Path,
    scale: usize,
    range: Option<&str>,
    bpp: usize,
    tilemap: bool,
) -> Result<()> {
    let base = filename
        .rsplit('.')
        .next_back()
        .unwrap_or(filename)
        .to_ascii_uppercase();
    let base_lower = base.to_ascii_lowercase();

    // 파일별 하위 폴더
    let output_dir = output_dir.join(&base_lower);
    std::fs::create_dir_all(&output_dir)?;

    // ===== 타일맵 모드 =====
    if tilemap {
        println!("=== SPR Diff SSP (Tilemap): {} ===\n", filename);
        println!("[JP] ROM에서 추출...");
        let pixels_a = extract_tilemap_from_rom(rom_path, filename, "JP")?;
        println!("\n[EN] SSP에서 추출...");
        let pixels_b = extract_tilemap_from_ssp(rom_path, ssp_path, filename)?;
        let out_path = output_dir.join(format!("{}_tilemap.png", base_lower));
        write_diff_png(&pixels_a, &pixels_b, &out_path, scale)?;
        return Ok(());
    }

    println!("=== SPR Diff (SSP): {} ===\n", filename);
    println!("[JP] ROM에서 추출...");
    let data_a = extract_from_rom(rom_path, filename, "JP")?;

    println!("\n[EN] SSP에서 추출...");
    let en_raw = extract_from_ssp(ssp_path, filename)?;
    let data_b = maybe_decompress(&en_raw, "EN")?;

    let (slice_a, slice_b, range_suffix) = if let Some(range_str) = range {
        let (start, end) = parse_range(range_str)?;
        let end_a = end.min(data_a.len());
        let end_b = end.min(data_b.len());
        println!(
            "\n  범위: 0x{:04X}-0x{:04X} ({} bytes)",
            start, end, end - start
        );
        (
            data_a[start..end_a].to_vec(),
            data_b[start..end_b].to_vec(),
            format!("_0x{:04X}", start),
        )
    } else {
        (data_a, data_b, String::new())
    };

    let min_len = slice_a.len().min(slice_b.len());
    let diff_count: usize = slice_a[..min_len]
        .iter()
        .zip(&slice_b[..min_len])
        .filter(|(a, b)| a != b)
        .count()
        + slice_a.len().abs_diff(slice_b.len());
    let max_len = slice_a.len().max(slice_b.len());

    println!("\n=== Diff 통계 ===");
    println!("  JP: {} bytes", slice_a.len());
    println!("  EN: {} bytes", slice_b.len());
    if max_len > 0 {
        println!(
            "  변경 바이트: {} / {} ({:.1}%)",
            diff_count, max_len,
            diff_count as f64 / max_len as f64 * 100.0
        );
    }

    let clusters = find_diff_clusters(&slice_a, &slice_b, 32);
    println!("  Diff 클러스터 (gap>32): {}", clusters.len());

    for &width in widths {
        println!("\n=== width={} ===", width);
        let bpr = match bpp { 8 => width, _ => width / 2 };
        if bpr == 0 {
            continue;
        }
        let rows = min_len / bpr;
        println!("  bpr={}, rows={}", bpr, rows);

        let a_pixels = render_bitmap(&slice_a, width, bpp);
        let b_pixels = render_bitmap(&slice_b, width, bpp);
        let row_count = a_pixels.len().min(b_pixels.len());

        let gap = 2;
        let combined_width = width * 3 + gap * 2;
        let mut combined = Vec::with_capacity(row_count);
        for y in 0..row_count {
            let mut row = Vec::with_capacity(combined_width);
            row.extend_from_slice(&a_pixels[y]);
            row.extend(std::iter::repeat_n(80, gap));
            row.extend_from_slice(&b_pixels[y]);
            row.extend(std::iter::repeat_n(80, gap));
            for x in 0..width {
                if a_pixels[y][x] != b_pixels[y][x] {
                    row.push(255);
                } else {
                    row.push(a_pixels[y][x] / 4);
                }
            }
            combined.push(row);
        }

        let out_path = output_dir.join(format!("{}{}_w{}.png", base_lower, range_suffix, width));
        write_png(&out_path, &combined, combined_width, scale)?;
        println!("  → {}", out_path.display());

        if !clusters.is_empty() {
            println!("\n  Diff 구간 (width={} 기준):", width);
            for (i, &(start, end)) in clusters.iter().enumerate() {
                let row_start = start / bpr;
                let row_end = end.div_ceil(bpr);
                println!(
                    "    #{:2}: offset 0x{:04X}-0x{:04X} ({:5} bytes) → row {:4}-{:4}",
                    i, start, end, end - start, row_start, row_end,
                );
            }
        }
    }

    Ok(())
}

/// 연속된 diff 바이트를 클러스터로 묶기.
fn find_diff_clusters(a: &[u8], b: &[u8], gap_threshold: usize) -> Vec<(usize, usize)> {
    let min_len = a.len().min(b.len());
    let mut diff_offsets: Vec<usize> = Vec::new();
    for i in 0..min_len {
        if a[i] != b[i] {
            diff_offsets.push(i);
        }
    }
    if diff_offsets.is_empty() {
        return Vec::new();
    }

    let mut clusters = Vec::new();
    let mut start = diff_offsets[0];
    let mut end = diff_offsets[0];
    for &off in &diff_offsets[1..] {
        if off - end > gap_threshold {
            clusters.push((start, end));
            start = off;
        }
        end = off;
    }
    clusters.push((start, end));
    clusters
}

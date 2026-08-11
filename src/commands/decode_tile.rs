//! `decode-tile` 커맨드: 한글↔타일코드↔JP 역추적 (garbled text 디버깅).

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};

use wakuwaku_puyo::text;

pub fn cmd_decode_tile(
    charmap_path: &Path,
    translations_dir: &Path,
    query: &str,
    rom_path: &Path,
) -> Result<()> {
    use wakuwaku_puyo::text::glyph::{collect_korean_frequencies, build_single_table};

    let charmap_json = std::fs::read_to_string(charmap_path)
        .context("charmap JSON 읽기 실패")?;
    let base_table = text::GlyphTable::from_charmap_json(&charmap_json)?;

    let jp_tile_to_char = base_table.forward_map();

    let seq_dir = translations_dir.parent().unwrap_or(translations_dir).join("seq");
    let bin_dir = translations_dir.parent().unwrap_or(translations_dir).join("binary");
    let scan = text::scan_translations(translations_dir)?;
    let seq_scan = if seq_dir.is_dir() {
        text::scan_translations(&seq_dir)?
    } else {
        text::ScanResult { groups: HashMap::new(), file_count: 0, entry_count: 0 }
    };
    let bin_scan = if bin_dir.is_dir() {
        Some(text::scan_translations(&bin_dir)?)
    } else {
        None
    };
    let korean_freq = collect_korean_frequencies(&scan, &seq_scan, bin_scan.as_ref());
    let (_table, kr_mappings) = build_single_table(&base_table, &korean_freq);

    let mut kr_to_tile: HashMap<char, u16> = HashMap::new();
    for &(ch, tile) in &kr_mappings {
        kr_to_tile.insert(ch, tile);
    }

    eprintln!("매핑: JP {}개, KR {}개", jp_tile_to_char.len(), kr_to_tile.len());

    println!("=== Garbled 역추적: \"{}\" ===", query);
    println!();
    let mut jp_reconstructed = String::new();
    for ch in query.chars() {
        if let Some(&tile) = kr_to_tile.get(&ch) {
            let jp = jp_tile_to_char.get(&tile).copied().unwrap_or('?');
            let zone = if tile < 128 { "A" }
                else if tile < 768 { "B" }
                else { "C" };
            println!("  '{}' → tile 0x{:04X} (Zone {}) → JP '{}'", ch, tile, zone, jp);
            jp_reconstructed.push(jp);
        } else {
            println!("  '{}' → 매핑 없음 (fallback 공백)", ch);
            jp_reconstructed.push('□');
        }
    }
    println!();
    println!("JP 복원: {}", jp_reconstructed);

    let tile_bytes: Vec<u8> = query.chars()
        .filter_map(|ch| kr_to_tile.get(&ch))
        .flat_map(|&tile| tile.to_be_bytes())
        .collect();

    if tile_bytes.len() >= 4 {
        use wakuwaku_puyo::disc::{DiscImage, iso9660::Iso9660};
        if let Ok(disc) = DiscImage::from_bin_file(rom_path) {
            let iso = Iso9660::parse(&disc)?;
            if let Some(entry) = iso.find_file(&disc, "0WAKUPUY.BIN")? {
                let bin_data = iso.extract_file(&disc, &entry)?;
                {
                    let base_addr: u32 = 0x06004000;
                    let mut hits = Vec::new();
                    let mut pos = 0;
                    while pos + tile_bytes.len() <= bin_data.len() {
                        if bin_data[pos..pos + tile_bytes.len()] == tile_bytes[..] {
                            hits.push(pos);
                        }
                        pos += 1;
                    }
                    println!();
                    if hits.is_empty() {
                        println!("0WAKUPUY.BIN 내 타일코드 시퀀스: 0건");
                        if tile_bytes.len() >= 4 {
                            println!("부분 매치 (2문자 단위):");
                            for i in (0..tile_bytes.len()).step_by(4) {
                                let end = (i + 4).min(tile_bytes.len());
                                if end - i < 4 { break; }
                                let sub = &tile_bytes[i..end];
                                let mut sub_hits = Vec::new();
                                let mut sp = 0;
                                while sp + 4 <= bin_data.len() {
                                    if bin_data[sp..sp + 4] == sub[..] {
                                        sub_hits.push(sp);
                                    }
                                    sp += 1;
                                }
                                let jp_pair = format!("{}{}",
                                    jp_tile_to_char.get(&u16::from_be_bytes([sub[0], sub[1]])).copied().unwrap_or('?'),
                                    jp_tile_to_char.get(&u16::from_be_bytes([sub[2], sub[3]])).copied().unwrap_or('?'),
                                );
                                if !sub_hits.is_empty() {
                                    let addrs: Vec<String> = sub_hits.iter().take(5)
                                        .map(|&p| format!("0x{:08X}", base_addr + p as u32))
                                        .collect();
                                    println!("  \"{}\" ({:02X}{:02X} {:02X}{:02X}): {}건 — {}",
                                        jp_pair, sub[0], sub[1], sub[2], sub[3],
                                        sub_hits.len(), addrs.join(", "));
                                }
                            }
                        }
                    } else {
                        let addrs: Vec<String> = hits.iter().take(10)
                            .map(|&p| format!("0x{:08X}", base_addr + p as u32))
                            .collect();
                        println!("0WAKUPUY.BIN 내 타일코드 시퀀스: {}건 — {}", hits.len(), addrs.join(", "));
                        for &hit in hits.iter().take(3) {
                            let ctx_start = hit.saturating_sub(8);
                            let ctx_end = (hit + tile_bytes.len() + 8).min(bin_data.len());
                            let ctx = &bin_data[ctx_start..ctx_end];
                            print!("  0x{:08X}: ", base_addr + ctx_start as u32);
                            for (i, &b) in ctx.iter().enumerate() {
                                let abs = ctx_start + i;
                                if abs >= hit && abs < hit + tile_bytes.len() {
                                    print!("[{:02X}]", b);
                                } else {
                                    print!(" {:02X} ", b);
                                }
                            }
                            println!();
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

//! Garbled text 분석 도구: scan-garbled, dump-binary-strings, dump-menu-extras.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result};

use wakuwaku_puyo::text;

// ---------------------------------------------------------------------------
// scan-garbled: 바이너리 전수조사 — 회수된 타일코드 참조 스캔
// ---------------------------------------------------------------------------

/// 바이너리(0WAKUPUY.BIN)에서 회수된 Zone C/B 타일코드를 참조하는 모든 위치를 찾는다.
pub fn cmd_scan_garbled(
    charmap_path: &Path,
    translations_dir: &Path,
    rom_path: &Path,
) -> Result<()> {
    use wakuwaku_puyo::disc::{DiscImage, iso9660::Iso9660};
    use wakuwaku_puyo::disasm::{AddressSpace, MemoryRegion, RecursiveDisassembler};
    use wakuwaku_puyo::disasm::analysis::AddrType;
    use wakuwaku_puyo::text::glyph::{collect_korean_frequencies, build_single_table};

    // --- 1. 매핑 테이블 구축 ---
    let charmap_json = std::fs::read_to_string(charmap_path)
        .context("charmap JSON 읽기 실패")?;
    let base_table = text::GlyphTable::from_charmap_json(&charmap_json)?;
    let jp_tile_to_char = base_table.forward_map().clone();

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

    // 회수된 타일코드 집합
    let mut reclaimed_tiles: HashSet<u16> = HashSet::new();
    let mut tile_info: HashMap<u16, (String, String)> = HashMap::new();

    for &(kr_ch, tile_code) in &kr_mappings {
        reclaimed_tiles.insert(tile_code);
        let jp = jp_tile_to_char.get(&tile_code)
            .copied()
            .unwrap_or('?')
            .to_string();
        tile_info.insert(tile_code, (kr_ch.to_string(), jp));
    }

    eprintln!("회수된 타일코드: {}개", reclaimed_tiles.len());

    // --- 2. 바이너리 로드 + 디스어셈블리 ---
    let disc = DiscImage::from_bin_file(rom_path)
        .context("디스크 이미지 열기 실패")?;
    let iso = Iso9660::parse(&disc)?;
    let entry = iso.find_file(&disc, "0WAKUPUY.BIN")?
        .context("0WAKUPUY.BIN을 찾을 수 없음")?;
    let bin_data = iso.extract_file(&disc, &entry)?;
    let load_addr: u32 = 0x06004000;
    let bin_len = bin_data.len();

    eprintln!("0WAKUPUY.BIN: {} bytes, 로드 주소 0x{:08X}", bin_len, load_addr);

    let mut space = AddressSpace::new();
    space.add_region(MemoryRegion::new("1st_read", load_addr, bin_data.clone()));

    eprintln!("재귀 디스어셈블리 실행 중...");
    let mut disasm = RecursiveDisassembler::new(&space);
    disasm.add_entry_point(load_addr, Some("_start".into()));
    let db = disasm.run();
    eprintln!("디스어셈블리 완료: {} 함수, {} 코드 주소", db.functions.len(), db.code_count());

    let code_addrs: HashSet<u32> = db.addr_types.iter()
        .filter(|(_, t)| matches!(t, AddrType::Code | AddrType::FunctionEntry))
        .map(|(&addr, _)| addr)
        .collect();

    let literal_pool_addrs: HashSet<u32> = db.addr_types.iter()
        .filter(|(_, t)| matches!(t, AddrType::LiteralPool))
        .map(|(&addr, _)| addr)
        .collect();

    // --- 3. MOV.W 리터럴풀 스캔 ---
    println!("=== Pass 1: MOV.W 리터럴풀 — 16비트 즉값 로드에서 타일코드 탐색 ===");
    println!();

    struct MovWHit {
        instr_addr: u32,
        pool_addr: u32,
        tile_code: u16,
        jp: String,
        kr: String,
    }
    let mut movw_hits: Vec<MovWHit> = Vec::new();

    let end_addr = load_addr + bin_len as u32;
    let mut pc = load_addr;
    while pc < end_addr.saturating_sub(2) {
        let offset = (pc - load_addr) as usize;
        let opcode = u16::from_be_bytes([bin_data[offset], bin_data[offset + 1]]);

        if opcode >> 12 == 0x9 {
            let disp = (opcode & 0xFF) as u32;
            let pool_addr = pc.wrapping_add(4).wrapping_add(disp * 2);
            let pool_offset = pool_addr.wrapping_sub(load_addr) as usize;
            if pool_offset + 2 <= bin_len {
                let value = u16::from_be_bytes([bin_data[pool_offset], bin_data[pool_offset + 1]]);
                if reclaimed_tiles.contains(&value) && let Some((kr, jp)) = tile_info.get(&value) {
                    movw_hits.push(MovWHit {
                        instr_addr: pc,
                        pool_addr,
                        tile_code: value,
                        jp: jp.clone(),
                        kr: kr.clone(),
                    });
                }
            }
        }
        pc += 2;
    }

    // MOV.L 32비트 값 내 타일코드
    println!("--- MOV.L 리터럴풀 32비트 값 내 타일코드 ---");
    let mut movl_hits: Vec<(u32, u32, u32, u16, String, String, &str)> = Vec::new();
    for (&pool_addr, &value) in &db.literal_pool_values {
        let hi = (value >> 16) as u16;
        let lo = (value & 0xFFFF) as u16;
        for (half, label) in [(hi, "상위"), (lo, "하위")] {
            if reclaimed_tiles.contains(&half) && let Some((kr, jp)) = tile_info.get(&half) {
                movl_hits.push((pool_addr, value, value, half, jp.clone(), kr.clone(), label));
            }
        }
    }

    movw_hits.sort_by_key(|h| h.instr_addr);
    println!("--- MOV.W 16비트 즉값 로드 ({}건) ---", movw_hits.len());
    for hit in &movw_hits {
        println!("  0x{:08X}: MOV.W @(0x{:08X}), tile=0x{:04X} JP='{}' → KR='{}'",
            hit.instr_addr, hit.pool_addr, hit.tile_code, hit.jp, hit.kr);
    }
    println!();

    movl_hits.sort_by_key(|h| h.0);
    println!("--- MOV.L 32비트 값 내 타일코드 ({}건) ---", movl_hits.len());
    for &(pool_addr, value, _, tile, ref jp, ref kr, half) in &movl_hits {
        println!("  @0x{:08X} = 0x{:08X} → {} 0x{:04X} JP='{}' KR='{}'",
            pool_addr, value, half, tile, jp, kr);
    }
    println!();

    // --- 4. FF00-종료 타일 문자열 스캔 ---
    println!("=== Pass 2: 데이터 영역 — FF00-종료 타일코드 문자열 ===");
    println!();

    let mut tile_strings: Vec<(u32, Vec<u16>, String, String)> = Vec::new();

    let mut offset = 0usize;
    while offset + 2 <= bin_len {
        let addr = load_addr + offset as u32;

        if code_addrs.contains(&addr) || literal_pool_addrs.contains(&addr) {
            offset += 2;
            continue;
        }

        let w = u16::from_be_bytes([bin_data[offset], bin_data[offset + 1]]);

        if w == 0xFF00 {
            let _term_offset = offset;
            let mut tiles: Vec<u16> = Vec::new();
            let mut scan_off = offset.wrapping_sub(2);
            let mut has_reclaimed = false;

            while scan_off >= 2 {
                let scan_addr = load_addr + scan_off as u32;
                if code_addrs.contains(&scan_addr) || literal_pool_addrs.contains(&scan_addr) {
                    break;
                }
                let t = u16::from_be_bytes([bin_data[scan_off], bin_data[scan_off + 1]]);
                if t >= 0xFF00 {
                    break;
                }
                if !(0x0002..=0x0FFF).contains(&t) {
                    break;
                }
                tiles.push(t);
                if reclaimed_tiles.contains(&t) {
                    has_reclaimed = true;
                }
                if scan_off < 2 { break; }
                scan_off -= 2;
            }

            if has_reclaimed && !tiles.is_empty() {
                tiles.reverse();
                let start_addr = load_addr + scan_off as u32 + 2;
                let jp_str: String = tiles.iter()
                    .map(|t| jp_tile_to_char.get(t).copied().unwrap_or('?'))
                    .collect();
                let kr_str: String = tiles.iter()
                    .map(|t| {
                        if let Some((kr, _)) = tile_info.get(t) {
                            kr.clone()
                        } else {
                            jp_tile_to_char.get(t).copied().unwrap_or('?').to_string()
                        }
                    })
                    .collect();
                tile_strings.push((start_addr, tiles, jp_str, kr_str));
            }
        }

        offset += 2;
    }

    println!("FF00-종료 타일 문자열 (회수 타일 포함): {}건", tile_strings.len());
    for (addr, tiles, jp, kr) in &tile_strings {
        let reclaimed_count = tiles.iter().filter(|t| reclaimed_tiles.contains(t)).count();
        let tile_hex: Vec<String> = tiles.iter().map(|t| {
            if reclaimed_tiles.contains(t) {
                format!("[{:04X}]", t)
            } else {
                format!("{:04X}", t)
            }
        }).collect();
        println!("  0x{:08X}: JP=\"{}\" garbled=\"{}\" ({}/{} 회수) tiles={}",
            addr, jp, kr, reclaimed_count, tiles.len(), tile_hex.join(" "));
    }
    println!();

    // --- 5. 요약 ---
    println!("=== 요약 ===");
    println!("MOV.W 리터럴풀 히트: {}건", movw_hits.len());
    println!("MOV.L 32비트 내 히트: {}건", movl_hits.len());
    println!("FF00-종료 문자열 히트: {}건", tile_strings.len());

    let mut jp_chars_found: BTreeMap<String, usize> = BTreeMap::new();
    for hit in &movw_hits {
        *jp_chars_found.entry(hit.jp.clone()).or_insert(0) += 1;
    }
    for (_, tiles, _, _) in &tile_strings {
        for t in tiles {
            if reclaimed_tiles.contains(t) && let Some((_, jp)) = tile_info.get(t) {
                *jp_chars_found.entry(jp.clone()).or_insert(0) += 1;
            }
        }
    }
    println!("\n고유 JP 문자 참조 ({}종):", jp_chars_found.len());
    let mut sorted_jp: Vec<_> = jp_chars_found.into_iter().collect();
    sorted_jp.sort_by(|a, b| b.1.cmp(&a.1));
    for (jp, count) in sorted_jp.iter().take(50) {
        let jp_ch = jp.chars().next().unwrap_or('?');
        let tile = jp_tile_to_char.iter()
            .find(|&(_, &v)| v == jp_ch)
            .map(|(&k, _)| k)
            .unwrap_or(0);
        let kr = tile_info.get(&tile).map(|(k, _)| k.as_str()).unwrap_or("?");
        println!("  JP '{}' (0x{:04X}) → KR '{}': {}회", jp, tile, kr, count);
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// dump-binary-strings: 바이너리 내 FF00-종료 타일코드 문자열을 번역 JSON으로 덤프
// ---------------------------------------------------------------------------

pub fn cmd_dump_binary_strings(
    charmap_path: &Path,
    rom_path: &Path,
    start_addr: &str,
    end_addr: &str,
    output_path: &Path,
) -> Result<()> {
    use wakuwaku_puyo::disc::{DiscImage, iso9660::Iso9660};

    let start = super::disasm::parse_hex(start_addr)?;
    let end = super::disasm::parse_hex(end_addr)?;

    let charmap_json = std::fs::read_to_string(charmap_path)
        .context("charmap JSON 읽기 실패")?;
    let base_table = text::GlyphTable::from_charmap_json(&charmap_json)?;
    let jp_tile_to_char = base_table.forward_map().clone();

    let disc = DiscImage::from_bin_file(rom_path)
        .context("디스크 이미지 열기 실패")?;
    let iso = Iso9660::parse(&disc)?;
    let entry = iso.find_file(&disc, "0WAKUPUY.BIN")?
        .context("0WAKUPUY.BIN을 찾을 수 없음")?;
    let bin_data = iso.extract_file(&disc, &entry)?;
    let load_addr: u32 = 0x06004000;

    let md5 = format!("{:x}", md5::compute(&bin_data));

    let scan_start = (start - load_addr) as usize;
    let scan_end = (end - load_addr) as usize;

    if scan_end > bin_data.len() {
        anyhow::bail!("종료 주소 0x{:08X}가 바이너리 범위를 초과", end);
    }

    #[derive(serde::Serialize)]
    struct Entry {
        id: String,
        offset: String,
        raw_hex: String,
        text: String,
        ko: String,
        status: String,
        notes: String,
    }

    let mut entries: Vec<Entry> = Vec::new();
    let mut offset = scan_start;
    let mut entry_idx = 0u32;

    while offset + 2 <= scan_end {
        let mut term = None;
        let mut search = offset;
        while search + 2 <= scan_end {
            let w = u16::from_be_bytes([bin_data[search], bin_data[search + 1]]);
            if w == 0xFF00 {
                term = Some(search);
                break;
            }
            search += 2;
        }

        let term_off = match term {
            Some(t) => t,
            None => break,
        };

        let entry_end = term_off + 2;
        let entry_bytes = &bin_data[offset..entry_end];

        let mut tiles: Vec<u16> = Vec::new();
        for i in (0..entry_bytes.len()).step_by(2) {
            if i + 2 <= entry_bytes.len() {
                let t = u16::from_be_bytes([entry_bytes[i], entry_bytes[i + 1]]);
                tiles.push(t);
            }
        }

        let padding_count = tiles.iter().take_while(|&&t| t == 0x0000).count();
        let text_tiles = &tiles[padding_count..tiles.len() - 1];

        let mut jp_text = String::new();
        for &t in text_tiles {
            if t == 0x0080 {
                jp_text.push(' ');
            } else if let Some(&ch) = jp_tile_to_char.get(&t) {
                jp_text.push(ch);
            } else {
                jp_text.push_str(&format!("{{tile:{:04X}}}", t));
            }
        }
        jp_text.push_str("{ctrl:FF00}");

        let raw_hex: String = entry_bytes
            .iter()
            .map(|b| format!("{:02X}", b))
            .collect::<Vec<_>>()
            .join(" ");

        let addr = load_addr + offset as u32;

        entries.push(Entry {
            id: format!("BIN_STR_E{:04}", entry_idx),
            offset: format!("0x{:08X}", addr),
            raw_hex,
            text: jp_text,
            ko: String::new(),
            status: "untranslated".to_string(),
            notes: if padding_count > 0 {
                format!("{}워드 패딩, 고정 폭 엔트리", padding_count)
            } else {
                String::new()
            },
        });

        entry_idx += 1;
        offset = entry_end;
    }

    #[derive(serde::Serialize)]
    struct Output {
        source: String,
        source_md5: String,
        scan_range: String,
        entries: Vec<Entry>,
    }

    let output = Output {
        source: "0WAKUPUY.BIN".to_string(),
        source_md5: md5,
        scan_range: format!("0x{:08X}-0x{:08X}", start, end),
        entries,
    };

    let json = serde_json::to_string_pretty(&output)?;

    if output_path == Path::new("-") {
        println!("{}", json);
    } else {
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(output_path, &json)?;
        eprintln!(
            "{}개 엔트리 → {}",
            output.entries.len(),
            output_path.display()
        );
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// dump-menu-extras: MENU.SEQ 내 FF01/FF08 종료 미추출 텍스트 덤프
// ---------------------------------------------------------------------------

/// MENU.SEQ에서 기존 FF00 엔트리 사이/뒤에 있는 FF01/FF08 종료 텍스트를
/// 번역 JSON 형식으로 덤프한다.
pub fn cmd_dump_menu_extras(
    charmap_path: &Path,
    rom_path: &Path,
    existing_dir: &Path,
    output_dir: &Path,
) -> Result<()> {
    use wakuwaku_puyo::compression;
    use wakuwaku_puyo::disc::{DiscImage, iso9660::Iso9660};

    // charmap 로드
    let charmap_json = std::fs::read_to_string(charmap_path)
        .context("charmap JSON 읽기 실패")?;
    let base_table = text::GlyphTable::from_charmap_json(&charmap_json)?;
    let jp_tile_to_char = base_table.forward_map().clone();

    // MENU.SEQ 추출 + CNX 해제
    let disc = DiscImage::from_bin_file(rom_path)
        .context("디스크 이미지 열기 실패")?;
    let iso = Iso9660::parse(&disc)?;
    let entry = iso.find_file(&disc, "MENU.SEQ")?
        .context("MENU.SEQ를 찾을 수 없음")?;
    let compressed = iso.extract_file(&disc, &entry)?;
    let menu_data = if compression::is_cnx(&compressed) {
        compression::decompress(&compressed)?
    } else {
        compressed.clone()
    };
    let md5 = format!("{:x}", md5::compute(&menu_data));

    eprintln!("MENU.SEQ: {} bytes (해제 후)", menu_data.len());

    // 기존 번역 엔트리의 오프셋 범위 로드 (겹침 방지)
    let mut covered_ranges: Vec<(usize, usize)> = Vec::new();
    let scan_subdirs = ["needs_review", "needs_human_review", "complete", "in_progress"];
    for subdir in &scan_subdirs {
        let dir = existing_dir.join(subdir);
        if !dir.is_dir() { continue; }
        let mut json_files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("MENU_SEQ") && n.ends_with(".json"))
            })
            .collect();
        json_files.sort();

        for json_path in &json_files {
            let content = std::fs::read_to_string(json_path)?;
            let dump: wakuwaku_puyo::text::script::ScriptDump = serde_json::from_str(&content)
                .with_context(|| format!("{} 파싱 실패", json_path.display()))?;
            for e in &dump.entries {
                let off = usize::from_str_radix(e.offset.trim_start_matches("0x"), 16)
                    .unwrap_or(0);
                let len = e.raw_hex.split_whitespace().count();
                covered_ranges.push((off, off + len));
            }
        }
    }
    covered_ranges.sort();
    eprintln!("기존 엔트리: {} 범위 로드", covered_ranges.len());

    let is_covered = |off: usize| -> bool {
        covered_ranges.iter().any(|&(s, e)| s <= off && off < e)
    };

    // FF01/FF08/FF00 종료 텍스트 블록 파싱
    // 스캔 범위: 0x5A80(대사텍스트 시작) ~ 파일 끝
    #[derive(serde::Serialize)]
    struct DumpEntry {
        id: String,
        offset: String,
        raw_hex: String,
        text: String,
        ko: String,
        status: String,
        notes: String,
    }

    let mut entries: Vec<DumpEntry> = Vec::new();
    let scan_start = 0x5A80usize;
    let scan_end = menu_data.len();
    let mut offset = scan_start;

    while offset + 2 <= scan_end {
        // 기존 엔트리와 겹치면 건너뜀
        if is_covered(offset) {
            offset += 2;
            continue;
        }

        // 0x0000 패딩은 건너뜀
        let w = u16::from_be_bytes([menu_data[offset], menu_data[offset + 1]]);
        if w == 0x0000 {
            offset += 2;
            continue;
        }

        // 텍스트 블록 시작 — FF01/FF08/FF00까지 파싱
        let entry_start = offset;
        let mut raw_bytes: Vec<u8> = Vec::new();
        let mut jp_text = String::new();
        let mut has_glyph = false;
        let mut valid = false;

        while offset + 2 <= scan_end {
            let w = u16::from_be_bytes([menu_data[offset], menu_data[offset + 1]]);

            if w == 0xFF01 || w == 0xFF08 {
                raw_bytes.push(menu_data[offset]);
                raw_bytes.push(menu_data[offset + 1]);
                if offset + 6 <= scan_end {
                    let addr = u32::from_be_bytes([
                        menu_data[offset + 2], menu_data[offset + 3],
                        menu_data[offset + 4], menu_data[offset + 5],
                    ]);
                    raw_bytes.extend_from_slice(&menu_data[offset + 2..offset + 6]);
                    jp_text.push_str(&format!("{{ctrl:{:04X}:{:08X}}}", w, addr));
                    offset += 6;
                } else {
                    offset += 2;
                }
                valid = true;
                break;
            } else if w == 0xFF00 {
                raw_bytes.push(menu_data[offset]);
                raw_bytes.push(menu_data[offset + 1]);
                jp_text.push_str("{ctrl:FF00}");
                offset += 2;
                valid = true;
                break;
            } else if w == 0xFF02 {
                raw_bytes.push(menu_data[offset]);
                raw_bytes.push(menu_data[offset + 1]);
                jp_text.push('\n');
                offset += 2;
            } else if w == 0xFF0F || w == 0xFF10 || w == 0xFF11 {
                raw_bytes.push(menu_data[offset]);
                raw_bytes.push(menu_data[offset + 1]);
                offset += 2;
                // 2바이트 파라미터
                if offset + 2 <= scan_end {
                    let param = u16::from_be_bytes([menu_data[offset], menu_data[offset + 1]]);
                    raw_bytes.push(menu_data[offset]);
                    raw_bytes.push(menu_data[offset + 1]);
                    jp_text.push_str(&format!("{{ctrl:{:04X}:{:04X}}}", w, param));
                    offset += 2;
                }
            } else if w >= 0xFF00 {
                raw_bytes.push(menu_data[offset]);
                raw_bytes.push(menu_data[offset + 1]);
                jp_text.push_str(&format!("{{ctrl:{:04X}}}", w));
                offset += 2;
            } else if w == 0x0000 {
                // 패딩 도달 — 텍스트 블록 아님, 중단
                break;
            } else {
                // 글리프 타일코드
                raw_bytes.push(menu_data[offset]);
                raw_bytes.push(menu_data[offset + 1]);
                if w == 0x0080 {
                    jp_text.push(' ');
                } else if let Some(&ch) = jp_tile_to_char.get(&w) {
                    jp_text.push(ch);
                } else {
                    jp_text.push_str(&format!("{{tile:{:04X}}}", w));
                }
                has_glyph = true;
                offset += 2;
            }
        }

        if !valid || !has_glyph {
            continue;
        }

        let raw_hex = raw_bytes.iter()
            .map(|b| format!("{:02X}", b))
            .collect::<Vec<_>>()
            .join(" ");

        entries.push(DumpEntry {
            id: format!("MENU_SEQ_X{:04}", entries.len()),
            offset: format!("0x{:06X}", entry_start),
            raw_hex,
            text: jp_text,
            ko: String::new(),
            status: "untranslated".to_string(),
            notes: String::new(),
        });
    }

    eprintln!("추출된 엔트리: {}개", entries.len());

    // 32개씩 분할하여 JSON 출력
    std::fs::create_dir_all(output_dir)?;
    let chunk_size = 32;
    let num_files = entries.len().div_ceil(chunk_size);

    for i in 0..num_files {
        let start = i * chunk_size;
        let end = (start + chunk_size).min(entries.len());
        let chunk = &entries[start..end];

        #[derive(serde::Serialize)]
        struct Output<'a> {
            source: &'a str,
            source_md5: &'a str,
            entries: &'a [DumpEntry],
        }

        let output = Output {
            source: "MENU.SEQ",
            source_md5: &md5,
            entries: chunk,
        };

        let fname = output_dir.join(format!("MENU_SEQ_X{:02}.json", i + 1));
        let json = serde_json::to_string_pretty(&output)?;
        std::fs::write(&fname, &json)?;
        eprintln!("  {} ({}개)", fname.display(), chunk.len());
    }

    Ok(())
}

//! `check-glyphs` 커맨드: 글리프 슬롯 dry-run 분석 (ROM 불필요).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result};

use wakuwaku_puyo::font::korean;

/// 소스 파일명에서 챕터 접두사 추출.
/// S1_0A.MES → "S1", MENU.SEQ → "MENU", TWR3_COM.MES → "TWR3"
fn chapter_of(source: &str) -> &str {
    let base = source
        .strip_suffix(".MES")
        .or_else(|| source.strip_suffix(".SEQ"))
        .unwrap_or(source);
    if base.starts_with("S1") || base.starts_with("S2") || base.starts_with("S3") || base.starts_with("S4") {
        &base[..2]
    } else if base.starts_with("TWR") && base.len() >= 4 {
        let end = base.find('_').unwrap_or(base.len()).min(4);
        &base[..end]
    } else if base.starts_with("SCENE") && base.len() >= 6 {
        &base[..6]
    } else {
        base.split('_').next().unwrap_or(base)
    }
}

/// 문자 카테고리 분류
fn char_category(ch: char) -> &'static str {
    if ('\u{AC00}'..='\u{D7A3}').contains(&ch) {
        "한글"
    } else if ('\u{3131}'..='\u{318E}').contains(&ch)
        || ('\u{1100}'..='\u{11FF}').contains(&ch)
    {
        "자모"
    } else if ('\u{3040}'..='\u{309F}').contains(&ch) {
        "히라가나"
    } else if ('\u{30A0}'..='\u{30FF}').contains(&ch) {
        "카타카나"
    } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
        "한자"
    } else if ch.is_ascii() {
        "ASCII"
    } else {
        "기타"
    }
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    match value.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}...", &value[..end]),
        None => value.to_owned(),
    }
}

fn needs_dynamic_slot(ch: char, mapped_tile: Option<u16>) -> bool {
    let is_korean = matches!(char_category(ch), "한글" | "자모");
    is_korean || mapped_tile.is_none()
}

fn is_korean_char(ch: char) -> bool {
    matches!(char_category(ch), "한글" | "자모")
}

/// Dry-run 글리프 할당 분석. ROM 없이 번역 JSON + charmap만으로 실행.
pub fn cmd_check_glyphs(
    translations_dir: &Path,
    charmap_path: &Path,
    verbose: bool,
) -> Result<()> {
    use wakuwaku_puyo::text::encoder::parse_ko_tokens;
    use wakuwaku_puyo::text::encoder::TextToken;
    use wakuwaku_puyo::text::script::{ScriptDump, TranslationStatus};

    println!("=== 글리프 슬롯 분석 (dry-run) ===\n");

    // 1. charmap 로드
    let charmap_json = std::fs::read_to_string(charmap_path)
        .with_context(|| format!("charmap 파일 읽기 실패: {}", charmap_path.display()))?;
    let mut glyph_table = wakuwaku_puyo::text::GlyphTable::from_charmap_json(&charmap_json)?;

    if glyph_table.encode_char(' ').is_none() {
        glyph_table.add_mapping(0x0080, ' ');
    }
    if glyph_table.encode_char('\u{00B7}').is_none() {
        glyph_table.add_mapping(korean::zone_c_tile_code(69), '\u{00B7}');
    }

    // 2. 번역 JSON 스캔 (MES + SEQ + BIN)
    let scan_dirs = ["needs_review", "needs_human_review", "complete"];
    let base_dir = translations_dir.parent().unwrap_or(translations_dir);
    let seq_dir = base_dir.join("seq");
    let bin_dir = base_dir.join("binary");
    let all_dirs: Vec<std::path::PathBuf> = scan_dirs
        .iter()
        .flat_map(|d| {
            let mut dirs = vec![translations_dir.join(d)];
            if seq_dir.is_dir() {
                dirs.push(seq_dir.join(d));
            }
            if bin_dir.is_dir() {
                dirs.push(bin_dir.join(d));
            }
            dirs
        })
        .filter(|p| p.is_dir())
        .collect();

    let mut char_freq: HashMap<char, usize> = HashMap::new();
    let mut char_sources: HashMap<char, Vec<(String, String, String)>> = HashMap::new();
    let mut unsafe_16x16_sources: HashMap<(char, u16), Vec<(String, String)>> = HashMap::new();
    let mut total_files = 0usize;
    let mut total_entries = 0usize;

    for dir in &all_dirs {
        let mut json_files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        json_files.sort();

        for json_path in json_files {
            let content = std::fs::read_to_string(&json_path)
                .with_context(|| format!("{} 읽기 실패", json_path.display()))?;
            let dump: ScriptDump = serde_json::from_str(&content)
                .with_context(|| format!("{} JSON 파싱 실패", json_path.display()))?;
            total_files += 1;

            for entry in &dump.entries {
                if !matches!(
                    entry.status,
                    TranslationStatus::NeedsReview
                        | TranslationStatus::NeedsHumanReview
                        | TranslationStatus::Done
                ) {
                    continue;
                }
                let ko = match &entry.ko {
                    Some(ko) if !ko.is_empty() => ko,
                    _ => continue,
                };
                total_entries += 1;

                let tokens = match parse_ko_tokens(ko) {
                    Ok(t) => t,
                    Err(_) => continue,
                };

                let snippet = if ko.chars().count() > 60 {
                    let end = ko
                        .char_indices()
                        .nth(60)
                        .map(|(i, _)| i)
                        .unwrap_or(ko.len());
                    format!("{}...", &ko[..end])
                } else {
                    ko.clone()
                };

                for token in &tokens {
                    if let TextToken::Text(s) = token {
                        let shares_korean_render_run = s.chars().any(is_korean_char);
                        for ch in s.chars() {
                            *char_freq.entry(ch).or_insert(0) += 1;
                            char_sources.entry(ch).or_default().push((
                                dump.source.clone(),
                                entry.id.clone(),
                                snippet.clone(),
                            ));
                            if shares_korean_render_run
                                && !is_korean_char(ch)
                                && let Some(tile) = glyph_table.encode_char(ch)
                                && !korean::is_16x16_text_tile_start(tile)
                            {
                                unsafe_16x16_sources
                                    .entry((ch, tile))
                                    .or_default()
                                    .push((dump.source.clone(), entry.id.clone()));
                            }
                        }
                    }
                }
            }
        }
    }

    println!("스캔: {} JSON 파일, {} 엔트리", total_files, total_entries);

    // 3. 문자 분류
    let mut charmap_existing: Vec<(char, usize)> = Vec::new();
    let mut needs_slot: Vec<(char, usize)> = Vec::new();

    // RECLAIMABLE 타일코드 집합 (Zone C + Zone B 16x16)
    let reclaimable_tile_codes: HashSet<u16> = {
        let mut set = HashSet::new();
        for &idx in korean::RECLAIMABLE_SLOTS {
            set.insert(korean::zone_c_tile_code(idx));
        }
        for &(tile_start, _) in korean::ZONE_B_16X16_SLOTS {
            set.insert(tile_start);
        }
        set
    };

    // RECLAIMABLE 충돌: charmap에 있지만 해당 슬롯이 한글로 덮어써질 기호
    let mut reclaimable_conflicts: Vec<(char, usize, u16)> = Vec::new();

    for (&ch, &freq) in &char_freq {
        let mapped_tile = glyph_table.encode_char(ch);
        if needs_dynamic_slot(ch, mapped_tile) {
            needs_slot.push((ch, freq));
        } else if let Some(tile) = mapped_tile {
            if reclaimable_tile_codes.contains(&tile) && char_category(ch) != "한글" {
                // 이 기호의 Zone C 슬롯이 한글로 덮어써질 예정
                reclaimable_conflicts.push((ch, freq, tile));
            }
            charmap_existing.push((ch, freq));
        }
    }

    charmap_existing.sort_by(|a, b| b.1.cmp(&a.1));
    needs_slot.sort_by(|a, b| b.1.cmp(&a.1));

    let mut cat_count: BTreeMap<&str, usize> = BTreeMap::new();
    for &(ch, _) in &needs_slot {
        *cat_count.entry(char_category(ch)).or_insert(0) += 1;
    }

    println!("\n--- 문자 분류 ---");
    println!(
        "고유 문자 총 수: {} (charmap 등록: {}, 새 슬롯 필요: {})",
        char_freq.len(),
        charmap_existing.len(),
        needs_slot.len()
    );
    println!("새 슬롯 필요 문자 카테고리:");
    for (cat, count) in &cat_count {
        println!("  {}: {}개", cat, count);
    }

    // 3b. RECLAIMABLE 기호 충돌 경고
    if !reclaimable_conflicts.is_empty() {
        reclaimable_conflicts.sort_by(|a, b| b.1.cmp(&a.1));
        println!(
            "\n⚠️  RECLAIMABLE 기호 충돌: {}건 — 번역에서 사용하는 기호의 슬롯이 한글로 덮어써짐!",
            reclaimable_conflicts.len()
        );
        for &(ch, freq, tile) in &reclaimable_conflicts {
            let examples: Vec<String> = char_sources.get(&ch)
                .map(|srcs| srcs.iter().take(2).map(|(s, id, _)| format!("{}#{}", s, id)).collect())
                .unwrap_or_default();
            println!(
                "    '{}' (tile 0x{:04X}, {}회) — 사용: {}",
                ch, tile, freq, examples.join(", ")
            );
        }
        println!("    → 번역에서 다른 문자로 대체하거나 RECLAIMABLE_SLOTS에서 제거 필요");
    }

    if !unsafe_16x16_sources.is_empty() {
        let mut unsafe_mappings: Vec<_> = unsafe_16x16_sources.iter().collect();
        unsafe_mappings.sort_by_key(|((ch, tile), _)| (*tile, *ch));
        println!(
            "\n⚠️  16×16 텍스트 비호환 매핑: {}건 — 한글과 같은 렌더 run에서 8×8/8×16 코드를 사용!",
            unsafe_mappings.len()
        );
        for (&(ch, tile), sources) in unsafe_mappings {
            let mut unique: Vec<_> = sources.iter().collect::<HashSet<_>>().into_iter().collect();
            unique.sort();
            let examples: Vec<String> = unique
                .into_iter()
                .take(3)
                .map(|(source, entry_id)| format!("{}#{}", source, entry_id))
                .collect();
            println!(
                "    '{}' (tile 0x{:04X}) — 사용: {}",
                ch,
                tile,
                examples.join(", ")
            );
        }
        println!("    → 보존된 16×16 글리프 시작 타일로 매핑 필요");
    }

    // 4. 슬롯 시나리오
    let zone_c_slots = korean::RECLAIMABLE_SLOTS.len();
    let zone_b_slots = korean::ZONE_B_16X16_SLOTS.len();
    let total_slots_c = zone_c_slots;
    let total_slots_cb = zone_c_slots + zone_b_slots;

    let need_count = needs_slot.len();
    let assigned_c = need_count.min(total_slots_c);
    let unassigned_c = need_count.saturating_sub(total_slots_c);
    let assigned_cb = need_count.min(total_slots_cb);
    let unassigned_cb = need_count.saturating_sub(total_slots_cb);

    println!("\n--- 슬롯 시나리오 ---");
    println!(
        "  Zone C only : {}/{} 할당, {} 미할당 {}",
        assigned_c, total_slots_c, unassigned_c,
        if unassigned_c == 0 { "(OK)" } else { "(초과!)" }
    );
    println!(
        "  Zone C + B  : {}/{} 할당, {} 미할당 {}",
        assigned_cb, total_slots_cb, unassigned_cb,
        if unassigned_cb == 0 { "(OK)" } else { "(초과!)" }
    );

    // 5. 할당/미할당 목록
    let assigned_chars: Vec<(char, usize)> = needs_slot[..assigned_c].to_vec();
    let unassigned_chars_c: Vec<(char, usize)> = needs_slot[assigned_c..].to_vec();
    let unassigned_chars_cb: Vec<(char, usize)> = if need_count > total_slots_cb {
        needs_slot[assigned_cb..].to_vec()
    } else {
        Vec::new()
    };

    println!("\n--- 할당됨: {} 문자 (빈도순 상위, Zone C 기준) ---", assigned_chars.len());
    for row in assigned_chars.chunks(10) {
        let line: Vec<String> = row.iter().map(|(ch, freq)| format!("{}({})", ch, freq)).collect();
        println!("  {}", line.join(" "));
    }

    if !unassigned_chars_c.is_empty() {
        println!("\n--- 미할당 (Zone C only): {} 문자 ---", unassigned_chars_c.len());
        let cb_unassigned_set: HashSet<char> = unassigned_chars_cb.iter().map(|&(ch, _)| ch).collect();
        for row in unassigned_chars_c.chunks(10) {
            let line: Vec<String> = row.iter().map(|(ch, freq)| {
                let marker = if cb_unassigned_set.contains(ch) { "!" } else { "" };
                format!("{}{}({})", ch, marker, freq)
            }).collect();
            println!("  {}", line.join(" "));
        }
        if !unassigned_chars_cb.is_empty() {
            println!("  (! = Zone C+B에서도 미할당)");
        }

        if verbose {
            println!("\n--- 미할당 문자 사용 예시 (Zone C only) ---");
            for &(ch, freq) in &unassigned_chars_c {
                if let Some(sources) = char_sources.get(&ch) {
                    let cat = char_category(ch);
                    println!("  [{}] freq={} ({})", ch, freq, cat);
                    let mut seen = HashSet::new();
                    let mut shown = 0usize;
                    for (fname, eid, snippet) in sources {
                        let key = (fname.as_str(), eid.as_str());
                        if !seen.insert(key) { continue; }
                        let hl = snippet.replace(ch, &format!("【{}】", ch));
                        let truncated = truncate_chars(&hl, 80);
                        println!("    {} #{}: {}", fname, eid, truncated);
                        shown += 1;
                        if shown >= 3 {
                            let total_unique = sources.iter()
                                .map(|(f, e, _)| (f.as_str(), e.as_str()))
                                .collect::<HashSet<_>>().len();
                            if total_unique > 3 { println!("    ... 외 {}건", total_unique - 3); }
                            break;
                        }
                    }
                }
            }
        }
    }

    // 6. 빈도 Top 50
    let mut all_freq: Vec<(char, usize)> = char_freq.iter().map(|(&c, &f)| (c, f)).collect();
    all_freq.sort_by(|a, b| b.1.cmp(&a.1));
    println!("\n--- 빈도 Top 50 (전체 문자) ---");
    for row in all_freq.iter().take(50).collect::<Vec<_>>().chunks(10) {
        let line: Vec<String> = row.iter().map(|(ch, freq)| format!("{}({})", ch, freq)).collect();
        println!("  {}", line.join(" "));
    }

    // 7. 단일 소스/챕터 전용 문자
    let mut single_source_chars: Vec<(char, usize, String)> = Vec::new();
    let mut single_chapter_chars: Vec<(char, usize, String)> = Vec::new();

    for &(ch, freq) in &needs_slot {
        if let Some(sources) = char_sources.get(&ch) {
            let unique_sources: HashSet<&str> = sources.iter().map(|(f, _, _)| f.as_str()).collect();
            let unique_chapters: HashSet<&str> = sources.iter().map(|(f, _, _)| chapter_of(f)).collect();
            if unique_sources.len() == 1 {
                single_source_chars.push((ch, freq, unique_sources.into_iter().next().unwrap().to_string()));
            }
            if unique_chapters.len() == 1 {
                single_chapter_chars.push((ch, freq, unique_chapters.into_iter().next().unwrap().to_string()));
            }
        }
    }

    single_source_chars.sort_by(|a, b| a.1.cmp(&b.1));
    single_chapter_chars.sort_by(|a, b| a.1.cmp(&b.1));

    println!("\n--- 단일 소스 전용: {} 문자 (번역 조절 후보) ---", single_source_chars.len());
    for (ch, freq, source) in &single_source_chars {
        let cat = char_category(*ch);
        let examples: Vec<String> = if let Some(sources) = char_sources.get(ch) {
            sources.iter().map(|(_, eid, snippet)| {
                let hl = snippet.replace(*ch, &format!("【{}】", ch));
                let truncated = truncate_chars(&hl, 70);
                format!("#{}: {}", eid, truncated)
            }).collect::<HashSet<_>>().into_iter().take(2).collect()
        } else { Vec::new() };
        println!("  {} freq={} src={} ({}) | {}", ch, freq, source, cat, examples.join(" / "));
    }

    println!("\n--- 단일 챕터 전용: {} 문자 ---", single_chapter_chars.len());
    let mut by_chapter: BTreeMap<String, Vec<(char, usize)>> = BTreeMap::new();
    for (ch, freq, chap) in &single_chapter_chars {
        by_chapter.entry(chap.clone()).or_default().push((*ch, *freq));
    }
    for (chap, mut chars) in by_chapter {
        chars.sort_by(|a, b| a.1.cmp(&b.1));
        let line: Vec<String> = chars.iter().map(|(ch, freq)| format!("{}({})", ch, freq)).collect();
        println!("  [{}] {}자: {}", chap, chars.len(), line.join(" "));
    }

    // 8. 일본어 잔존
    let jp_chars: Vec<(char, usize)> = needs_slot.iter()
        .filter(|&&(ch, _)| matches!(char_category(ch), "히라가나" | "카타카나" | "한자"))
        .copied().collect();
    if !jp_chars.is_empty() {
        println!("\n--- 일본어 잔존 문자: {} 문자 ---", jp_chars.len());
        for &(ch, freq) in &jp_chars {
            let cat = char_category(ch);
            let sources = char_sources.get(&ch).map(|s| {
                let unique: HashSet<&str> = s.iter().map(|(f, _, _)| f.as_str()).collect();
                let list: Vec<&str> = unique.into_iter().take(3).collect();
                list.join(", ")
            }).unwrap_or_default();
            println!("  {} freq={} ({}) src: {}", ch, freq, cat, sources);
        }
    }

    // 요약
    println!("\n--- 요약 ---");
    println!("번역 조절로 Zone C only({}슬롯)에 맞추려면:", total_slots_c);
    println!("  현재 새 슬롯 필요: {}자", need_count);
    println!("  제거 필요: {}자", unassigned_c);
    println!("  단일 소스 전용: {}자 (빈도 합계: {})",
        single_source_chars.len(),
        single_source_chars.iter().map(|(_, f, _)| f).sum::<usize>()
    );

    if !reclaimable_conflicts.is_empty() || !unsafe_16x16_sources.is_empty() {
        anyhow::bail!("16×16 텍스트 글리프 레이아웃 충돌이 남아 있습니다.");
    }

    if !unassigned_chars_cb.is_empty() {
        anyhow::bail!(
            "Zone C+B 슬롯 초과: {}자가 미할당입니다. 번역 조절 또는 슬롯 추가가 필요합니다.",
            unassigned_chars_cb.len()
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{needs_dynamic_slot, truncate_chars};

    #[test]
    fn truncate_chars_preserves_short_multibyte_text() {
        assert_eq!(truncate_chars("가나다", 4), "가나다");
    }

    #[test]
    fn truncate_chars_cuts_only_at_character_boundaries() {
        assert_eq!(truncate_chars("가나다라마", 3), "가나다...");
    }

    #[test]
    fn every_korean_character_consumes_dynamic_capacity() {
        assert!(needs_dynamic_slot('큰', Some(0x0200)));
        assert!(needs_dynamic_slot('큰', Some(0x0100)));
        assert!(needs_dynamic_slot('큰', None));
        assert!(!needs_dynamic_slot('A', Some(0x000C)));
        assert!(needs_dynamic_slot('A', None));
    }
}

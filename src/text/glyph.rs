use std::collections::HashMap;

use anyhow::{Context, Result};

/// FONT16B.CEL 타일 인덱스 ↔ 유니코드 문자 매핑 테이블.
///
/// font16b_charmap.json에서 로드. 3개 존:
/// - Zone A (tiles 2-127): 8×8, tile = offset + index
/// - Zone B (tiles 128-767): 8×16 인터리브, tile = 128 + block*128 + local
/// - Zone C (tiles 768-4079): 16×16 인터리브 2-tile, tile = 768 + block*128 + local*2
#[derive(Debug, Clone)]
pub struct GlyphTable {
    /// tile_code → character
    forward: HashMap<u16, char>,
    /// character → tile_code
    reverse: HashMap<char, u16>,
}

/// charmap.json 내부 존 구조
#[derive(serde::Deserialize)]
struct ZoneData {
    tile_offset: u16,
    chars: Vec<Option<String>>,
}

#[derive(serde::Deserialize)]
struct CharmapJson {
    zone_a: ZoneData,
    zone_b: ZoneData,
    zone_c: ZoneData,
}

impl GlyphTable {
    /// font16b_charmap.json에서 테이블 생성
    pub fn from_charmap_json(json: &str) -> Result<Self> {
        let charmap: CharmapJson =
            serde_json::from_str(json).context("charmap JSON 파싱 실패")?;

        let mut forward = HashMap::new();
        let mut reverse = HashMap::new();

        /// JSON 문자열을 단일 char로 변환. 빈 문자열/플레이스홀더/멀티char는 None.
        fn to_single_char(s: &str) -> Option<char> {
            if s.is_empty() || s == "□" {
                return None;
            }
            let mut chars = s.chars();
            let first = chars.next()?;
            if chars.next().is_some() {
                // 멀티 char 엔트리 — 스킵
                return None;
            }
            Some(first)
        }

        // Zone A: tile = offset + index (직접 매핑)
        for (i, ch) in charmap.zone_a.chars.iter().enumerate() {
            if let Some(s) = ch
                && let Some(c) = to_single_char(s) {
                    let tile = charmap.zone_a.tile_offset + i as u16;
                    forward.insert(tile, c);
                    reverse.insert(c, tile);
                }
        }

        // Zone B: 인터리브 128-tile 블록, 64 glyphs per block
        for (i, ch) in charmap.zone_b.chars.iter().enumerate() {
            if let Some(s) = ch
                && let Some(c) = to_single_char(s) {
                    let block = (i / 64) as u16;
                    let local = (i % 64) as u16;
                    let tile = charmap.zone_b.tile_offset + block * 128 + local;
                    forward.insert(tile, c);
                    reverse.entry(c).or_insert(tile);
                }
        }

        // Zone C: 인터리브 128-tile 블록, 32 glyphs per block, 2 tiles per glyph
        // reverse는 insert로 덮어쓰기 — 16×16 모드에서 기호가 올바르게 렌더링되도록
        // Zone C tile code를 우선 사용 (Zone A/B 8×8/8×16 코드를 16×16 모드에서 쓰면 깨짐)
        for (i, ch) in charmap.zone_c.chars.iter().enumerate() {
            if let Some(s) = ch
                && let Some(c) = to_single_char(s) {
                    let block = (i / 32) as u16;
                    let local = (i % 32) as u16;
                    let tile = charmap.zone_c.tile_offset + block * 128 + local * 2;
                    forward.insert(tile, c);
                    reverse.insert(c, tile);
                }
        }

        Ok(GlyphTable { forward, reverse })
    }

    /// 2바이트 타일 코드를 문자열로 디코딩
    pub fn decode(&self, tile_code: u16) -> String {
        match self.forward.get(&tile_code) {
            Some(&ch) => ch.to_string(),
            None => format!("{{tile:{:04X}}}", tile_code),
        }
    }

    /// 문자(char) → 타일 코드 역방향 룩업 (할당 없음)
    pub fn encode_char(&self, ch: char) -> Option<u16> {
        self.reverse.get(&ch).copied()
    }

    /// 문자열 → 타일 코드 역방향 룩업 (첫 번째 문자 사용, 호환용)
    pub fn encode(&self, s: &str) -> Option<u16> {
        let ch = s.chars().next()?;
        self.encode_char(ch)
    }

    /// 해당 타일 코드가 텍스트 글리프인지 (매핑이 있는지)
    pub fn is_text_glyph(&self, tile_code: u16) -> bool {
        self.forward.contains_key(&tile_code)
    }

    /// 매핑된 글리프 총 개수
    pub fn glyph_count(&self) -> usize {
        self.forward.len()
    }

    /// 새 매핑 추가 (한글 글리프 등록용)
    pub fn add_mapping(&mut self, tile_code: u16, ch: char) {
        self.forward.insert(tile_code, ch);
        // 호출자가 명시적으로 추가한 동적 매핑이 원본 문자표의 중복 문자나
        // OCR 주석에서 생긴 오래된 역매핑보다 우선해야 한다.
        self.reverse.insert(ch, tile_code);
    }

    /// 원본 JP tile_code→문자 매핑 (역추적용)
    pub fn forward_map(&self) -> &HashMap<u16, char> {
        &self.forward
    }
}

// ---------------------------------------------------------------------------
// 단일 글리프 테이블 생성 (빈도순 슬롯 할당)
// ---------------------------------------------------------------------------

use crate::font::korean;

/// 빈도순 할당에서 `index`번째로 사용하는 16×16 물리 타일 코드.
pub fn assignment_tile_code(index: usize) -> Option<u16> {
    if index < korean::RECLAIMABLE_SLOTS.len() {
        Some(korean::zone_c_tile_code(
            korean::RECLAIMABLE_SLOTS[index],
        ))
    } else {
        korean::ZONE_B_16X16_SLOTS
            .get(index - korean::RECLAIMABLE_SLOTS.len())
            .map(|&(tile_code, _)| tile_code)
    }
}

fn is_korean_char(ch: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&ch)
        || ('\u{1100}'..='\u{11FF}').contains(&ch)
        || ('\u{3131}'..='\u{318E}').contains(&ch)
}

/// 전체 스캔 결과에서 한글 빈도맵 수집 (루트 구분 없음).
pub fn collect_korean_frequencies(
    scan: &super::scan::ScanResult,
    seq_scan: &super::scan::ScanResult,
    bin_scan: Option<&super::scan::ScanResult>,
) -> HashMap<char, usize> {
    let mut freq: HashMap<char, usize> = HashMap::new();

    let bin_iter = bin_scan.into_iter().flat_map(|s| s.groups.iter());
    for (_source_name, patches) in scan.groups.iter().chain(seq_scan.groups.iter()).chain(bin_iter) {
        for patch in patches {
            for token in &patch.tokens {
                if let crate::text::TextToken::Text(s) = token {
                    for ch in s.chars() {
                        if is_korean_char(ch) {
                            *freq.entry(ch).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }

    freq
}

/// 빈도순 단일 글리프 테이블 생성.
///
/// 전략: 빈도 높은 문자부터 Zone C reclaimable → Zone B 16x16 슬롯에 할당.
/// 슬롯 초과분은 매핑하지 않는다. 호출자는 `mappings.len()`과 필요 문자 수를
/// 비교해 빌드 실패 또는 번역 조절 안내를 해야 한다.
pub fn build_single_table(
    base_table: &GlyphTable,
    freq: &HashMap<char, usize>,
) -> (GlyphTable, Vec<(char, u16)>) {
    let mut sorted: Vec<(char, usize)> = freq.iter().map(|(&ch, &f)| (ch, f)).collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let zone_c_count = korean::RECLAIMABLE_SLOTS.len();
    let zone_b_count = korean::ZONE_B_16X16_SLOTS.len();
    let total_slots = zone_c_count + zone_b_count;

    let mut table = base_table.clone();
    let mut mappings: Vec<(char, u16)> = Vec::new();

    let assignable = sorted.len().min(total_slots);
    for (i, &(ch, _)) in sorted.iter().take(assignable).enumerate() {
        let tile_code = assignment_tile_code(i).expect("할당 가능 범위의 tile code");
        table.add_mapping(tile_code, ch);
        mappings.push((ch, tile_code));
    }

    (table, mappings)
}

#[cfg(test)]
#[path = "glyph_tests.rs"]
mod tests;

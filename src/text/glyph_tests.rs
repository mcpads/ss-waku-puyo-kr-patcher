use super::*;

fn load_test_table() -> GlyphTable {
    let json = std::fs::read_to_string("assets/font16b_charmap.json")
        .expect("font16b_charmap.json required for tests");
    GlyphTable::from_charmap_json(&json).unwrap()
}

#[test]
fn load_charmap() {
    let table = load_test_table();
    assert!(table.glyph_count() > 1000, "should have >1000 mappings");
}

#[test]
fn base_jp_charmap_has_no_single_hangul_annotations() {
    let json = std::fs::read_to_string("assets/font16b_charmap.json")
        .expect("font16b_charmap.json required for tests");
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut offenders = Vec::new();

    for zone in ["zone_a", "zone_b", "zone_c"] {
        for (index, value) in value[zone]["chars"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let Some(annotation) = value.as_str() else {
                continue;
            };
            let mut chars = annotation.chars();
            let Some(ch) = chars.next() else {
                continue;
            };
            if chars.next().is_none() && is_korean_char(ch) {
                offenders.push(format!("{zone}[{index}]={annotation}"));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "원본 JP charmap의 단일 한글 OCR/UI 주석은 텍스트 글리프로 오인된다: {}",
        offenders.join(", ")
    );

    let table = load_test_table();
    assert_eq!(table.encode_char('큰'), None);
    assert_eq!(table.decode(0x02AC), "{tile:02AC}");
}

#[test]
fn explicit_dynamic_mapping_replaces_an_existing_reverse_mapping() {
    let mut table = load_test_table();
    let original = table.encode_char('A').expect("base A mapping");
    assert_ne!(original, 0x7000);

    table.add_mapping(0x7000, 'A');

    assert_eq!(table.encode_char('A'), Some(0x7000));
    assert_eq!(table.decode(0x7000), "A");
}

#[test]
fn decode_zone_a_ascii() {
    let table = load_test_table();
    // Zone A: tile_offset=2, char[0]='0', char[9]='9', char[10]='A'
    assert_eq!(table.decode(2), "0");  // tile 2 = first char
    assert_eq!(table.decode(12), "A"); // tile 12 = char[10]
}

#[test]
fn decode_zone_b_digit() {
    let table = load_test_table();
    // Zone B: chars[2]='0' → tile = 128 + 0*128 + 2 = 130
    assert_eq!(table.decode(130), "0");
}

#[test]
fn decode_zone_c_kanji_ka() {
    let table = load_test_table();
    // カ = tile 0x068A = 1674
    assert_eq!(table.decode(0x068A), "カ");
}

#[test]
fn decode_zone_b_long_vowel() {
    let table = load_test_table();
    // ー = tile 0x042E = 1070
    assert_eq!(table.decode(0x042E), "ー");
}

#[test]
fn decode_unknown_tile() {
    let table = load_test_table();
    let result = table.decode(0);
    assert!(
        result.starts_with("{tile:"),
        "tile 0 should be unknown: got {}",
        result
    );
}

#[test]
fn encode_roundtrip() {
    let table = load_test_table();
    let tile = table.encode("カ").expect("カ should encode");
    assert_eq!(table.decode(tile), "カ");
}

#[test]
fn encode_comma_uses_preserved_zone_c_glyph() {
    let table = load_test_table();

    // 대사 렌더러는 16×16 모드에서 tile, tile+1, tile+64, tile+65를 소비한다.
    // Zone A의 8×8 콤마(0x0063)를 쓰면 TL 외 세 타일이 깨지므로,
    // 보존된 Zone C 슬롯 72(0x0410)를 반드시 선택해야 한다.
    assert_eq!(table.encode_char(','), Some(0x0410));
    assert_eq!(table.decode(0x0410), ",");
}

#[test]
fn is_text_glyph() {
    let table = load_test_table();
    assert!(table.is_text_glyph(0x068A));  // カ
    assert!(!table.is_text_glyph(0));       // not text
    assert!(!table.is_text_glyph(0xFFFF)); // control code range
}

#[test]
fn build_single_table_basic() {
    let base = load_test_table();
    let mut freq = HashMap::new();
    freq.insert('가', 100);
    freq.insert('나', 50);
    freq.insert('다', 10);

    let (table, mappings) = build_single_table(&base, &freq);

    assert_eq!(mappings.len(), 3);
    assert_eq!(mappings[0].0, '가');
    assert_eq!(mappings[1].0, '나');
    assert_eq!(mappings[2].0, '다');

    for &(ch, tile_code) in &mappings {
        assert_eq!(table.encode_char(ch), Some(tile_code));
    }
}

#[test]
fn assignment_tile_code_covers_every_physical_korean_slot() {
    let total_slots = crate::font::korean::RECLAIMABLE_SLOTS.len()
        + crate::font::korean::ZONE_B_16X16_SLOTS.len();
    let codes: Vec<u16> = (0..total_slots)
        .map(|index| assignment_tile_code(index).expect("physical slot"))
        .collect();

    assert_eq!(codes.len(), total_slots);
    assert_eq!(
        codes
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        total_slots
    );
    assert_eq!(assignment_tile_code(total_slots), None);
}

#[test]
fn build_single_table_overflow() {
    let base = load_test_table();
    let total_slots = crate::font::korean::RECLAIMABLE_SLOTS.len()
        + crate::font::korean::ZONE_B_16X16_SLOTS.len();

    let mut freq = HashMap::new();
    for (i, ch) in ('\u{AC00}'..).enumerate() {
        if i >= total_slots + 5 {
            break;
        }
        freq.insert(ch, total_slots + 10 - i);
    }

    let (table, mappings) = build_single_table(&base, &freq);
    assert_eq!(mappings.len(), total_slots);

    let unassigned = ('\u{AC00}'..)
        .nth(total_slots + 4)
        .expect("test char");
    assert_eq!(table.encode_char(unassigned), None);
}

#[test]
fn build_single_table_deterministic() {
    let base = load_test_table();
    let mut freq = HashMap::new();
    freq.insert('가', 100);
    freq.insert('나', 100);
    freq.insert('다', 100);
    freq.insert('라', 50);
    freq.insert('마', 50);

    let (_, mappings_a) = build_single_table(&base, &freq);
    let (_, mappings_b) = build_single_table(&base, &freq);

    assert_eq!(mappings_a, mappings_b);
}

#[test]
fn build_single_table_empty() {
    let base = load_test_table();
    let freq = HashMap::new();

    let (table, mappings) = build_single_table(&base, &freq);
    assert!(mappings.is_empty());
    assert!(table.is_text_glyph(0x068A));
}

#[test]
fn collect_korean_frequencies_basic() {
    use crate::text::encoder::{PatchEntry, TextToken};
    use crate::text::scan::ScanResult;

    let mut groups = HashMap::new();
    groups.insert(
        "test.mes".to_string(),
        vec![PatchEntry {
            offset: 0,
            orig_len: 10,
            tokens: vec![
                TextToken::Text("가나다가".to_string()),
                TextToken::Ctrl(vec![0xFF01]),
                TextToken::Text("가ABC라".to_string()),
            ],
            entry_id: "0".to_string(),
            replacements: None,
            no_pad: false,
            preserve_full: false,
        }],
    );

    let scan = ScanResult {
        groups,
        file_count: 1,
        entry_count: 1,
    };
    let empty_scan = ScanResult {
        groups: HashMap::new(),
        file_count: 0,
        entry_count: 0,
    };

    let freq = collect_korean_frequencies(&scan, &empty_scan, None);

    assert_eq!(freq[&'가'], 3);
    assert_eq!(freq[&'나'], 1);
    assert_eq!(freq[&'다'], 1);
    assert_eq!(freq[&'라'], 1);
    assert!(!freq.contains_key(&'A'));
}

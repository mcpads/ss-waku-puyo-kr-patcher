use super::*;

// === Migrated from korean.rs inline tests ===

#[test]
fn zone_c_offsets_glyph_0() {
    let (tl, tr, bl, br) = zone_c_tile_offsets(0);
    assert_eq!(tl, 768 * 32);
    assert_eq!(tr, 769 * 32);
    assert_eq!(bl, 832 * 32);
    assert_eq!(br, 833 * 32);
}

#[test]
fn zone_c_offsets_glyph_1() {
    let (tl, tr, bl, br) = zone_c_tile_offsets(1);
    assert_eq!(tl, 770 * 32);
    assert_eq!(tr, 771 * 32);
    assert_eq!(bl, 834 * 32);
    assert_eq!(br, 835 * 32);
}

#[test]
fn zone_c_offsets_glyph_32() {
    let (tl, tr, bl, br) = zone_c_tile_offsets(32);
    assert_eq!(tl, 896 * 32);
    assert_eq!(tr, 897 * 32);
    assert_eq!(bl, 960 * 32);
    assert_eq!(br, 961 * 32);
}

#[test]
fn text_tile_start_rejects_zone_a_comma_and_accepts_zone_c_comma() {
    assert!(!is_16x16_text_tile_start(0x0063));
    assert!(is_16x16_text_tile_start(0x0410));
    assert!(is_16x16_text_tile_start(0x0080));
}

#[test]
fn text_tile_start_rejects_non_start_zone_c_tiles() {
    assert!(!is_16x16_text_tile_start(0x0411));
    assert!(!is_16x16_text_tile_start(0x0450));
}

#[test]
fn zone_c_tile_code_matches() {
    assert_eq!(zone_c_tile_code(0), 768);
    assert_eq!(zone_c_tile_code(1), 770);
    assert_eq!(zone_c_tile_code(32), 896);
}

#[test]
fn palette_to_tiles_roundtrip() {
    let mut palette = [0u8; 256];
    palette[0] = 6;
    palette[8] = 3;
    palette[128] = 1;
    palette[136] = 5;
    let tiles = palette_to_tiles(&palette);
    assert_eq!(tiles[0] >> 4, 6);
    assert_eq!(tiles[32] >> 4, 3);
    assert_eq!(tiles[64] >> 4, 1);
    assert_eq!(tiles[96] >> 4, 5);
}

#[test]
fn ellipsis_is_one_compact_three_dot_glyph() {
    let font = load_font(include_bytes!("../../assets/fonts/MaplestoryLight.ttf")).unwrap();
    let coverage = render_glyph(&font, '…', 14.0);
    let occupied_columns: Vec<usize> = (0..16)
        .filter(|&x| (0..16).any(|y| coverage[y * 16 + x] != 0))
        .collect();
    let occupied_rows: Vec<usize> = (0..16)
        .filter(|&y| (0..16).any(|x| coverage[y * 16 + x] != 0))
        .collect();

    assert_eq!(occupied_columns, vec![4, 5, 7, 8, 10, 11]);
    assert_eq!(occupied_rows, vec![10, 11]);
}

// === New: RECLAIMABLE_SLOTS verification ===

#[test]
fn reclaimable_slots_count() {
    assert_eq!(RECLAIMABLE_SLOTS.len(), 734);
}

#[test]
fn reclaimable_slots_sorted_and_unique() {
    for window in RECLAIMABLE_SLOTS.windows(2) {
        assert!(window[0] < window[1], "not sorted or duplicate: {} >= {}", window[0], window[1]);
    }
}

#[test]
fn reclaimable_slots_within_zone_c() {
    for &slot in RECLAIMABLE_SLOTS {
        // 슬롯 824-827은 파일 확장으로 추가 (원본 828 범위 초과)
        assert!(slot < 832, "Zone C extended range exceeded: {}", slot);
    }
}

#[test]
fn reclaimable_slots_no_overlap_with_preserve() {
    // slot 0은 null 빈 타일로 회수됨. 나머지는 UI/기호 보존.
    let preserve: &[usize] = &[
        98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110,
        112, 113, 114, 158, 159, 254, 255,
    ];
    for &p in preserve {
        assert!(
            !RECLAIMABLE_SLOTS.contains(&p),
            "preserve slot {} found in RECLAIMABLE_SLOTS", p
        );
    }
}

#[test]
fn reclaimable_slots_no_overlap_with_active_rerender() {
    // 미사용 리렌더링 33개는 회수됨 — 사용 중인 리렌더링만 겹침 검사
    let reclaimed_rerender: std::collections::HashSet<usize> = [
        8, 9, 10, 12, 13, 14, 20, 27, 28, 31, 35, 36, 39, 46, 47, 52,
        53, 59, 60, 62, 64, 66, 67, 68, 71, 74, 75, 76, 83, 84, 89, 91, 92,
    ].into_iter().collect();
    // slot 111은 null 빈 타일로 회수됨
    let active_rerender: Vec<usize> = (1..=62).chain(64..=97)
        .filter(|s| !reclaimed_rerender.contains(s))
        .collect();
    for r in active_rerender {
        assert!(
            !RECLAIMABLE_SLOTS.contains(&r),
            "active rerender slot {} found in RECLAIMABLE_SLOTS", r
        );
    }
}

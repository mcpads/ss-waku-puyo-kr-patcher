use super::*;

#[test]
fn control_code_params() {
    assert_eq!(control_code_param_count(0xFF00), 0);
    assert_eq!(control_code_param_count(0xFF01), 2);
    assert_eq!(control_code_param_count(0xFF02), 0);
    assert_eq!(control_code_param_count(0xFF05), 1);
    assert_eq!(control_code_param_count(0xFF06), 2);
    assert_eq!(control_code_param_count(0xFF08), 2);
    assert_eq!(control_code_param_count(0xFF0F), 1);
    assert_eq!(control_code_param_count(0xFF10), 1);
    assert_eq!(control_code_param_count(0xFF11), 1);
    assert_eq!(control_code_param_count(0xFF13), 1);
    assert_eq!(control_code_param_count(0xFF18), 1);
    assert_eq!(control_code_param_count(0xFF19), 5);
    assert_eq!(control_code_param_count(0xFF1A), 0);
    assert_eq!(control_code_param_count(0xFF1B), 2);
    assert_eq!(control_code_param_count(0xFF1C), 1);
    assert_eq!(control_code_param_count(0xFF1F), 1);
    assert_eq!(control_code_param_count(0xFF20), 4);
}

#[test]
fn parse_pointer_table_basic() {
    // 2 pointers: base=0x00200000, table=8 bytes
    let mut data = vec![0u8; 16];
    data[0..4].copy_from_slice(&0x00200008u32.to_be_bytes());
    data[4..8].copy_from_slice(&0x0020000Cu32.to_be_bytes());
    // msg 0 at offset 8: tile 3 + FF00
    data[8] = 0x00;
    data[9] = 0x03;
    data[10] = 0xFF;
    data[11] = 0x00;
    // msg 1 at offset 12: FF00 only
    data[12] = 0xFF;
    data[13] = 0x00;

    let (ptrs, base) = parse_pointer_table(&data);
    assert_eq!(ptrs.len(), 2);
    assert_eq!(base, 0x00200000);
    assert_eq!((ptrs[0] - base) as usize, 8);
    assert_eq!((ptrs[1] - base) as usize, 12);
}

#[test]
fn parse_mes_decodes_synthetic_pointer_table() {
    let table = crate::text::GlyphTable::from_charmap_json(
        r#"{
            "zone_a":{"tile_offset":3,"chars":["あ","い"]},
            "zone_b":{"tile_offset":128,"chars":[]},
            "zone_c":{"tile_offset":768,"chars":[]}
        }"#,
    )
    .unwrap();
    let mut data = vec![0u8; 18];
    data[0..4].copy_from_slice(&0x00200008u32.to_be_bytes());
    data[4..8].copy_from_slice(&0x00200010u32.to_be_bytes());
    data[8..16].copy_from_slice(&[
        0x00, 0x03, 0xFF, 0x02, 0x00, 0x04, 0xFF, 0x00,
    ]);
    data[16..18].copy_from_slice(&[0xFF, 0x00]);

    let dump = parse_mes(&data, "FIXTURE.MES", &table);

    assert_eq!(dump.source, "FIXTURE.MES");
    assert_eq!(dump.entries.len(), 1);
    assert_eq!(dump.entries[0].id, "FIXTURE_P000");
    assert_eq!(dump.entries[0].offset, "0x0008");
    assert_eq!(dump.entries[0].raw_hex, "00 03 FF 02 00 04 FF 00");
    assert_eq!(dump.entries[0].text, "あ\nい{ctrl:FF00}");
    assert_eq!(dump.filtered.len(), 1);
    assert_eq!(dump.filtered[0].id, "FIXTURE_P001");
}

#[test]
fn source_charmap_decodes_known_ocr_corrections() {
    let charmap_json = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
    let table = crate::text::GlyphTable::from_charmap_json(&charmap_json).unwrap();

    // MENU_SEQ_X0073 starts with raw tile 0x0F0C: 縮小マップ, not 緒小マップ.
    assert_eq!(table.decode(0x0F0C), "縮");
    // MENU_SEQ_X0121 starts with 素早い; repeated status text uses 減る/減って.
    assert_eq!(table.decode(0x0F26), "素");
    assert_eq!(table.decode(0x0FA0), "減");
}

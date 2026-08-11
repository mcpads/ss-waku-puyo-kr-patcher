use super::*;

#[test]
fn parse_simple_text() {
    let tokens = parse_ko_tokens("아르르").unwrap();
    assert_eq!(tokens, vec![TextToken::Text("아르르".into())]);
}

#[test]
fn parse_ctrl_code() {
    let tokens = parse_ko_tokens("{ctrl:FF05:0770}").unwrap();
    assert_eq!(tokens, vec![TextToken::Ctrl(vec![0xFF05, 0x0770])]);
}

#[test]
fn parse_tile_code() {
    let tokens = parse_ko_tokens("{tile:0080}").unwrap();
    assert_eq!(tokens, vec![TextToken::Tile(0x0080)]);
}

#[test]
fn parse_newline() {
    let tokens = parse_ko_tokens("가\n나").unwrap();
    assert_eq!(
        tokens,
        vec![
            TextToken::Text("가".into()),
            TextToken::Newline,
            TextToken::Text("나".into()),
        ]
    );
}

#[test]
fn parse_mixed() {
    let tokens = parse_ko_tokens("아르르\n「안녕{tile:0080}세계{ctrl:FF05:0770}").unwrap();
    assert_eq!(
        tokens,
        vec![
            TextToken::Text("아르르".into()),
            TextToken::Newline,
            TextToken::Text("「안녕".into()),
            TextToken::Tile(0x0080),
            TextToken::Text("세계".into()),
            TextToken::Ctrl(vec![0xFF05, 0x0770]),
        ]
    );
}

#[test]
fn parse_ascii_ellipsis_as_one_glyph() {
    let tokens = parse_ko_tokens("그래... 더욱").unwrap();
    assert_eq!(tokens, vec![TextToken::Text("그래… 더욱".into())]);

    let table = GlyphTable::from_charmap_json(
        &std::fs::read_to_string("assets/font16b_charmap.json").unwrap(),
    )
    .unwrap();
    let encoded = encode_tokens(&parse_ko_tokens("...").unwrap(), &table).unwrap();
    let ellipsis = table.encode_char('…').unwrap().to_be_bytes();
    let period = table.encode_char('.').unwrap().to_be_bytes();

    assert_eq!(
        encoded.windows(2).filter(|word| *word == ellipsis).count(),
        1
    );
    assert_eq!(
        encoded.windows(2).filter(|word| *word == period).count(),
        0
    );
}

#[test]
fn parse_long_ascii_pause_in_three_dot_groups() {
    let tokens = parse_ko_tokens(".........").unwrap();
    assert_eq!(tokens, vec![TextToken::Text("………".into())]);
}

#[test]
fn parse_short_period_run_without_rewriting_it() {
    let tokens = parse_ko_tokens("..").unwrap();
    assert_eq!(tokens, vec![TextToken::Text("..".into())]);
}

#[test]
fn shift_at_basic() {
    // 패치 A: offset 100, orig_len 10, new_len 14 -> delta +4, 누적 +4
    // 패치 B: offset 200, orig_len 8, new_len 6 -> delta -2, 누적 +2
    let shifts = vec![(110, 4), (208, 2)];

    assert_eq!(shift_at(&shifts, 50), 0); // 패치 A 전
    assert_eq!(shift_at(&shifts, 110), 4); // 패치 A 직후
    assert_eq!(shift_at(&shifts, 150), 4); // 패치 A와 B 사이
    assert_eq!(shift_at(&shifts, 208), 2); // 패치 B 직후
    assert_eq!(shift_at(&shifts, 300), 2); // 패치 B 이후
}

/// 테스트용 GlyphTable 생성 (최소 매핑)
fn make_test_table() -> GlyphTable {
    let json = std::fs::read_to_string("assets/font16b_charmap.json")
        .expect("font16b_charmap.json required for tests");
    let mut table = GlyphTable::from_charmap_json(&json).unwrap();
    // 한글 매핑 추가 (테스트용)
    table.add_mapping(0x0300, '가');
    table.add_mapping(0x0302, '나');
    table
}

fn tile_patch(offset: usize, orig_len: usize, tiles: &[u16]) -> PatchEntry {
    PatchEntry {
        offset,
        orig_len,
        tokens: tiles.iter().copied().map(TextToken::Tile).collect(),
        entry_id: format!("patch_{offset:X}"),
        replacements: None,
        no_pad: false,
        preserve_full: false,
    }
}

#[test]
fn choice_block_relocates_existing_pointer_target() {
    let table = make_test_table();
    let load_base = 0x0020_0000;
    let mut seq = vec![0; 0x40];
    seq[0x04..0x08].copy_from_slice(&(load_base + 0x20u32).to_be_bytes());
    seq[0x10..0x12].copy_from_slice(&0xFF00u16.to_be_bytes());

    let patches = vec![tile_patch(0x10, 2, &[0x0080, 0x0080])];
    let (result, warnings) =
        apply_seq_patches_choice_block(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(result.len(), 0x42);
    assert_eq!(&result[0x04..0x08], &(load_base + 0x22u32).to_be_bytes());
}

#[test]
fn choice_block_audit_reports_field_and_target_shifts() {
    let table = make_test_table();
    let load_base = 0x0020_0000;
    let mut seq = vec![0; 0x40];
    seq[0x04..0x08].copy_from_slice(&(load_base + 0x20u32).to_be_bytes());
    seq[0x20..0x24].copy_from_slice(&(load_base + 0x30u32).to_be_bytes());
    seq[0x10..0x12].copy_from_slice(&0xFF00u16.to_be_bytes());

    let patches = vec![tile_patch(0x10, 2, &[0x0080, 0x0080])];
    let (_, _, report) =
        apply_seq_patches_choice_block_audited(&seq, &patches, &table, load_base).unwrap();

    assert_eq!(report.original_size, 0x40);
    assert_eq!(report.relocated_size, 0x42);
    assert_eq!(report.pointer_candidates, 2);
    assert_eq!(report.pointer_fields_moved, 1);
    assert_eq!(report.pointer_values_changed, 2);
    assert_eq!(report.relocations[0].field_shift, 0);
    assert_eq!(report.relocations[0].target_shift, 2);
    assert_eq!(report.relocations[1].field_shift, 2);
    assert_eq!(report.relocations[1].target_shift, 2);
}

#[test]
fn choice_block_updates_pointer_field_after_it_moves() {
    let table = make_test_table();
    let load_base = 0x0020_0000;
    let mut seq = vec![0; 0x40];
    seq[0x20..0x24].copy_from_slice(&(load_base + 0x30u32).to_be_bytes());
    seq[0x10..0x12].copy_from_slice(&0xFF00u16.to_be_bytes());

    let patches = vec![tile_patch(0x10, 2, &[0x0080, 0x0080])];
    let (result, _) = apply_seq_patches_choice_block(&seq, &patches, &table, load_base).unwrap();

    assert_eq!(&result[0x22..0x26], &(load_base + 0x32u32).to_be_bytes());
}

#[test]
fn choice_block_ignores_pointer_like_bytes_inserted_by_patch() {
    let table = make_test_table();
    let load_base = 0x0020_0000;
    let mut seq = vec![0; 0x40];
    seq[0x10..0x12].copy_from_slice(&0xFF00u16.to_be_bytes());

    let patches = vec![tile_patch(0x10, 2, &[0x0020, 0x0020])];
    let (result, _) = apply_seq_patches_choice_block(&seq, &patches, &table, load_base).unwrap();

    assert_eq!(&result[0x10..0x14], &(load_base + 0x20u32).to_be_bytes());
}

fn direct_choice_fixture() -> (Vec<u8>, u32, usize, usize) {
    let load_base = 0x0020_9000;
    let block = 0x20;
    let target_a = 0x100;
    let target_b = 0x110;
    let mut seq = vec![0u8; 0x200];
    seq[block..block + 4].copy_from_slice(&SEQ_CHOICE_BLOCK_MARKER.to_be_bytes());
    for (relative, target) in [
        (0x04, 0x40),
        (0x18, target_a),
        (0x28, target_b),
        (0x6C, 0x8C),
        (0x70, 0x90),
        (0x74, 0x120),
    ] {
        seq[block + relative..block + relative + 4]
            .copy_from_slice(&(load_base + target as u32).to_be_bytes());
    }
    for (relative, value) in [
        (SEQ_CHOICE_X_FIELD, 0x00E0u16),
        (SEQ_CHOICE_WIDTH_FIELDS[0], 0x0070),
        (SEQ_CHOICE_HEIGHT_FIELDS[0], 0x0030),
        (SEQ_CHOICE_WIDTH_FIELDS[1], 0x0070),
        (SEQ_CHOICE_HEIGHT_FIELDS[1], 0x0030),
    ] {
        seq[block + relative..block + relative + 2].copy_from_slice(&value.to_be_bytes());
    }
    seq[target_a..target_a + 6].copy_from_slice(&[0x05, 0x00, 0x05, 0x02, 0xFF, 0x00]);
    seq[target_b..target_b + 10].copy_from_slice(&[
        0x05, 0x00, 0x05, 0x02, 0x05, 0x04, 0x05, 0x06, 0xFF, 0x00,
    ]);
    (seq, load_base, block, target_a)
}

fn direct_choice_patch_with_len(
    offset: usize,
    orig_len: usize,
    cells: usize,
    entry_id: &str,
) -> PatchEntry {
    let mut tokens = vec![TextToken::Tile(0x0300); cells];
    tokens.push(TextToken::Ctrl(vec![0xFF00]));
    PatchEntry {
        offset,
        orig_len,
        tokens,
        entry_id: entry_id.to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: false,
    }
}

fn direct_choice_patch(offset: usize, cells: usize, entry_id: &str) -> PatchEntry {
    direct_choice_patch_with_len(offset, 6, cells, entry_id)
}

/// GAME/MAP relocation 표면의 choice block 픽스처.
///
/// `text_in_block_tail`이 참이면 `MAP.SEQ`처럼 첫 항목 텍스트가 블록 tail 안에 놓인다.
/// 돌려주는 값은 `(seq, load_base, target_a, target_b)`다.
fn relocation_choice_fixture(
    block: usize,
    x: u16,
    width: u16,
    text_in_block_tail: bool,
) -> (Vec<u8>, u32, usize, usize) {
    let load_base = 0x0020_0000;
    let (target_a, target_b) = if text_in_block_tail {
        (block + 0x9C, block + 0xA2)
    } else {
        (0x140, 0x150)
    };
    let mut seq = vec![0u8; 0x200];
    seq[block..block + 4].copy_from_slice(&SEQ_CHOICE_BLOCK_MARKER.to_be_bytes());
    for (relative, target) in [
        (0x04, 0x08),
        (0x18, target_a),
        (0x28, target_b),
        (0x6C, 0x0C),
        (0x70, 0x10),
        (0x74, 0x14),
    ] {
        seq[block + relative..block + relative + 4]
            .copy_from_slice(&(load_base + target as u32).to_be_bytes());
    }
    for (relative, value) in [
        (SEQ_CHOICE_X_FIELD, x),
        (SEQ_CHOICE_WIDTH_FIELDS[0], width),
        (SEQ_CHOICE_HEIGHT_FIELDS[0], 0x0030),
        (SEQ_CHOICE_WIDTH_FIELDS[1], width),
        (SEQ_CHOICE_HEIGHT_FIELDS[1], 0x0030),
    ] {
        seq[block + relative..block + relative + 2].copy_from_slice(&value.to_be_bytes());
    }
    seq[target_a..target_a + 6].copy_from_slice(&[0x05, 0x00, 0x05, 0x02, 0xFF, 0x00]);
    seq[target_b..target_b + 10].copy_from_slice(&[
        0x05, 0x00, 0x05, 0x02, 0x05, 0x04, 0x05, 0x06, 0xFF, 0x00,
    ]);
    (seq, load_base, target_a, target_b)
}

fn read_choice_geometry(data: &[u8], block: usize) -> (u16, u16, u16) {
    let read = |relative: usize| {
        u16::from_be_bytes(data[block + relative..block + relative + 2].try_into().unwrap())
    };
    (
        read(SEQ_CHOICE_X_FIELD),
        read(SEQ_CHOICE_WIDTH_FIELDS[0]),
        read(SEQ_CHOICE_WIDTH_FIELDS[1]),
    )
}

#[test]
fn relocated_dungeon_entry_choice_moves_left_and_widens() {
    // GAME.SEQ 던전 진입 선택창: `들어간다` 4셀 / `들어가지 않는다` 8셀.
    let table = make_test_table();
    let block = 0x20;
    let (seq, load_base, target_a, target_b) =
        relocation_choice_fixture(block, 0x0100, 0x0050, false);
    let patches = [
        direct_choice_patch(target_a, 4, "ENTER"),
        direct_choice_patch_with_len(target_b, 10, 8, "DO_NOT_ENTER"),
    ];

    let (patched, warnings, report) =
        apply_seq_patches_choice_block_with_geometry(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.expanded_choice_blocks, 1);
    assert_eq!(read_choice_geometry(&patched, block), (0x00A0, 0x00A0, 0x00A0));
}

#[test]
fn relocated_choice_with_tail_text_is_shifted_inside_visible_viewport() {
    // MAP.SEQ 확인 선택창: 첫 항목 텍스트가 블록 tail 안에 있고 폭은 이미 충분하다.
    let table = make_test_table();
    let block = 0x20;
    let (seq, load_base, target_a, target_b) =
        relocation_choice_fixture(block, 0x0110, 0x0040, true);
    let patches = [
        direct_choice_patch(target_a, 1, "YES"),
        direct_choice_patch_with_len(target_b, 10, 3, "NO"),
    ];

    let (patched, warnings, report) =
        apply_seq_patches_choice_block_with_geometry(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.expanded_choice_blocks, 1);
    assert_eq!(read_choice_geometry(&patched, block), (0x00F0, 0x0050, 0x0050));
}

#[test]
fn relocated_choice_geometry_follows_the_block_when_earlier_text_grows() {
    let table = make_test_table();
    let block = 0x80;
    let (seq, load_base, target_a, target_b) =
        relocation_choice_fixture(block, 0x0100, 0x0050, false);
    let patches = [
        tile_patch(0x20, 2, &[0x0080, 0x0080, 0x0080]),
        direct_choice_patch(target_a, 4, "ENTER"),
        direct_choice_patch_with_len(target_b, 10, 8, "DO_NOT_ENTER"),
    ];

    let (patched, _, report) =
        apply_seq_patches_choice_block_with_geometry(&seq, &patches, &table, load_base).unwrap();

    assert_eq!(report.expanded_choice_blocks, 1);
    assert_eq!(
        read_choice_geometry(&patched, block + 4),
        (0x00A0, 0x00A0, 0x00A0)
    );
    assert_eq!(read_choice_geometry(&seq, block), (0x0100, 0x0050, 0x0050));
}

#[test]
fn relocated_choice_without_translation_keeps_original_geometry() {
    let table = make_test_table();
    let block = 0x20;
    let (seq, load_base, _, _) = relocation_choice_fixture(block, 0x0100, 0x0050, false);
    let patches = [tile_patch(0x1A0, 2, &[0x0080, 0x0080])];

    let (patched, _, report) =
        apply_seq_patches_choice_block_with_geometry(&seq, &patches, &table, load_base).unwrap();

    assert_eq!(report.expanded_choice_blocks, 0);
    assert_eq!(read_choice_geometry(&patched, block), (0x0100, 0x0050, 0x0050));
}

#[test]
fn direct_choice_overflow_moves_to_appendix_and_expands_box() {
    let table = make_test_table();
    let (seq, load_base, block, target_a) = direct_choice_fixture();
    let patches = [direct_choice_patch(target_a, 8, "DIRECT_CHOICE")];

    let (patched, warnings, report) =
        apply_seq_patches_choice_append(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.original_size, 0x200);
    assert_eq!(report.patched_size, 0x212);
    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.appended_bytes, 18);
    assert_eq!(report.redirected_pointer_fields, 1);
    assert_eq!(report.expanded_choice_blocks, 1);
    assert_eq!(
        &patched[block + 0x18..block + 0x1C],
        &(load_base + 0x200).to_be_bytes()
    );
    assert_eq!(
        u16::from_be_bytes(
            patched[block + SEQ_CHOICE_X_FIELD..block + SEQ_CHOICE_X_FIELD + 2]
                .try_into()
                .unwrap()
        ),
        0x00A0
    );
    for relative in SEQ_CHOICE_WIDTH_FIELDS {
        assert_eq!(
            u16::from_be_bytes(
                patched[block + relative..block + relative + 2]
                    .try_into()
                    .unwrap()
            ),
            0x00A0
        );
    }
    assert!(patched[0x200..].ends_with(&0xFF00u16.to_be_bytes()));
}

#[test]
fn direct_choice_exact_fit_adds_one_more_safety_cell() {
    let table = make_test_table();
    let (seq, load_base, block, target_a) = direct_choice_fixture();
    let patches = [direct_choice_patch(target_a, 6, "EXACT_FIT_CHOICE")];

    let (patched, warnings, report) =
        apply_seq_patches_choice_append(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.expanded_choice_blocks, 1);
    assert_eq!(
        u16::from_be_bytes(
            patched[block + SEQ_CHOICE_X_FIELD..block + SEQ_CHOICE_X_FIELD + 2]
                .try_into()
                .unwrap()
        ),
        0x00C0
    );
    for relative in SEQ_CHOICE_WIDTH_FIELDS {
        assert_eq!(
            u16::from_be_bytes(
                patched[block + relative..block + relative + 2]
                    .try_into()
                    .unwrap()
            ),
            0x0080
        );
    }
}

#[test]
fn translated_choice_that_fits_width_is_shifted_inside_visible_viewport() {
    let table = make_test_table();
    let (mut seq, load_base, block, target_a) = direct_choice_fixture();
    seq[block + SEQ_CHOICE_X_FIELD..block + SEQ_CHOICE_X_FIELD + 2]
        .copy_from_slice(&0x00F0u16.to_be_bytes());
    let patches = [direct_choice_patch(target_a, 5, "VISIBLE_RIGHT_CHOICE")];

    let (patched, warnings, report) =
        apply_seq_patches_choice_append(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.expanded_choice_blocks, 1);
    assert_eq!(
        u16::from_be_bytes(
            patched[block + SEQ_CHOICE_X_FIELD..block + SEQ_CHOICE_X_FIELD + 2]
                .try_into()
                .unwrap()
        ),
        0x00D0
    );
    for relative in SEQ_CHOICE_WIDTH_FIELDS {
        assert_eq!(
            u16::from_be_bytes(
                patched[block + relative..block + relative + 2]
                    .try_into()
                    .unwrap()
            ),
            0x0070
        );
    }
}

#[test]
fn direct_choice_append_rejects_an_undeclared_second_reference() {
    let table = make_test_table();
    let (mut seq, load_base, _, target_a) = direct_choice_fixture();
    seq[0x180..0x184].copy_from_slice(&(load_base + target_a as u32).to_be_bytes());
    let patches = [direct_choice_patch(target_a, 8, "AMBIGUOUS_CHOICE")];

    let error = apply_seq_patches_choice_append(&seq, &patches, &table, load_base).unwrap_err();

    assert!(error.to_string().contains("참조 분모 불일치"));
}

#[test]
fn non_choice_overflow_stays_in_place_and_warns() {
    let table = make_test_table();
    let (mut seq, load_base, _, _) = direct_choice_fixture();
    let target = 0x140;
    seq[target..target + 6].copy_from_slice(&[0x05, 0x00, 0x05, 0x02, 0xFF, 0x00]);
    let patches = [direct_choice_patch(target, 8, "NON_CHOICE")];

    let (patched, warnings, report) =
        apply_seq_patches_choice_append(&seq, &patches, &table, load_base).unwrap();

    assert_eq!(patched.len(), seq.len());
    assert_eq!(warnings.len(), 1);
    assert_eq!(report.appended_entries, 0);
    assert_eq!(report.expanded_choice_blocks, 0);
}

fn explicit_text_command(seq: &mut [u8], command_offset: usize, target: usize, load_base: u32) {
    seq[command_offset..command_offset + SEQ_EXPLICIT_TEXT_POINTER_PREFIX.len()]
        .copy_from_slice(&SEQ_EXPLICIT_TEXT_POINTER_PREFIX);
    let field = command_offset + SEQ_EXPLICIT_TEXT_POINTER_PREFIX.len();
    seq[field..field + 4].copy_from_slice(&(load_base + target as u32).to_be_bytes());
}

fn explicit_text_patch(offset: usize, entry_id: &str) -> PatchEntry {
    PatchEntry {
        offset,
        orig_len: 2,
        tokens: vec![TextToken::Tile(0x0300), TextToken::Ctrl(vec![0xFF00])],
        entry_id: entry_id.to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: false,
    }
}

#[test]
fn explicit_text_overflow_deduplicates_appendix_and_redirects_each_field() {
    let table = make_test_table();
    let load_base = 0x0020_9000;
    let mut seq = vec![0u8; 0x80];
    explicit_text_command(&mut seq, 0x00, 0x40, load_base);
    explicit_text_command(&mut seq, 0x20, 0x48, load_base);
    seq[0x40..0x42].copy_from_slice(&0xFF00u16.to_be_bytes());
    seq[0x48..0x4A].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patches = [
        explicit_text_patch(0x40, "SCENE_A"),
        explicit_text_patch(0x48, "SCENE_B"),
    ];

    let (patched, warnings, report) =
        apply_seq_patches_explicit_text_append(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.original_size, 0x80);
    assert_eq!(report.patched_size, 0x84);
    assert_eq!(report.appended_entries, 2);
    assert_eq!(report.unique_appended_strings, 1);
    assert_eq!(report.appended_bytes, 4);
    assert_eq!(report.redirected_pointer_fields, 2);
    assert_eq!(report.expanded_choice_blocks, 0);
    assert_eq!(&patched[0x0C..0x10], &(load_base + 0x80).to_be_bytes());
    assert_eq!(&patched[0x2C..0x30], &(load_base + 0x80).to_be_bytes());
    assert_eq!(&patched[0x80..0x84], &[0x03, 0x00, 0xFF, 0x00]);
}

#[test]
fn explicit_text_append_expands_an_embedded_choice_block() {
    let table = make_test_table();
    let (mut seq, load_base, block, target_a) = direct_choice_fixture();
    seq[block + 0x0C..block + 0x18].copy_from_slice(&SEQ_EXPLICIT_TEXT_POINTER_PREFIX);
    let patches = [direct_choice_patch(target_a, 8, "SCENE_CHOICE")];

    let (patched, warnings, report) =
        apply_seq_patches_explicit_text_append(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.expanded_choice_blocks, 1);
    assert_eq!(
        u16::from_be_bytes(
            patched[block + SEQ_CHOICE_X_FIELD..block + SEQ_CHOICE_X_FIELD + 2]
                .try_into()
                .unwrap()
        ),
        0x00A0
    );
    for relative in SEQ_CHOICE_WIDTH_FIELDS {
        assert_eq!(
            u16::from_be_bytes(
                patched[block + relative..block + relative + 2]
                    .try_into()
                    .unwrap()
            ),
            0x00A0
        );
    }
}

#[test]
fn explicit_text_append_rejects_a_non_explicit_pointer_context() {
    let table = make_test_table();
    let load_base = 0x0020_9000;
    let mut seq = vec![0u8; 0x60];
    seq[0x0C..0x10].copy_from_slice(&(load_base + 0x40u32).to_be_bytes());
    seq[0x40..0x42].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patches = [explicit_text_patch(0x40, "NOT_EXPLICIT")];

    let error =
        apply_seq_patches_explicit_text_append(&seq, &patches, &table, load_base).unwrap_err();

    assert!(error.to_string().contains("explicit text 명령이 아님"));
}

#[test]
fn explicit_text_append_rejects_a_second_reference() {
    let table = make_test_table();
    let load_base = 0x0020_9000;
    let mut seq = vec![0u8; 0x80];
    explicit_text_command(&mut seq, 0x00, 0x40, load_base);
    explicit_text_command(&mut seq, 0x20, 0x40, load_base);
    seq[0x40..0x42].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patches = [explicit_text_patch(0x40, "AMBIGUOUS_EXPLICIT")];

    let error =
        apply_seq_patches_explicit_text_append(&seq, &patches, &table, load_base).unwrap_err();

    assert!(error.to_string().contains("참조 분모가 1이 아님"));
}

#[test]
fn explicit_text_append_ignores_a_non_choice_marker_candidate() {
    let table = make_test_table();
    let load_base = 0x0020_9000;
    let mut seq = vec![0u8; 0x180];
    seq[0x20..0x24].copy_from_slice(&SEQ_CHOICE_BLOCK_MARKER.to_be_bytes());
    explicit_text_command(&mut seq, 0x80, 0x140, load_base);
    seq[0x140..0x142].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patches = [explicit_text_patch(0x140, "SCENE_NON_CHOICE_MARKER")];

    let (_, warnings, report) =
        apply_seq_patches_explicit_text_append(&seq, &patches, &table, load_base).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.expanded_choice_blocks, 0);
}

fn menu_overflow_patch(offset: usize, entry_id: &str, tile: u16) -> PatchEntry {
    PatchEntry {
        offset,
        orig_len: 2,
        tokens: vec![TextToken::Tile(tile), TextToken::Ctrl(vec![0xFF00])],
        entry_id: entry_id.to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: false,
    }
}

#[test]
fn menu_append_only_redirects_unique_aligned_pointers_and_deduplicates() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0xA0];
    seq[0x00..0x04].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
    seq[0x04..0x08].copy_from_slice(&[0x00, 0x01, 0x00, 0x01]);
    seq[0x10..0x14].copy_from_slice(&[0x27, 0x00, 0x02, 0x00]);
    seq[0x14..0x18].copy_from_slice(&[0x01, 0x00, 0x00, 0x00]);
    for (field, target) in [
        (0x08, 0x60),
        (0x18, 0x68),
        (0x28, 0x70),
        (0x2C, 0x70),
    ] {
        seq[field..field + 4].copy_from_slice(&(load_base + target as u32).to_be_bytes());
    }
    for target in [0x60, 0x68, 0x70, 0x78] {
        seq[target..target + 2].copy_from_slice(&0xFF00u16.to_be_bytes());
    }
    let patches = [
        menu_overflow_patch(0x60, "MENU_UNIQUE_A", 0x0300),
        menu_overflow_patch(0x68, "MENU_UNIQUE_B", 0x0300),
        menu_overflow_patch(0x70, "MENU_MULTI", 0x0302),
        menu_overflow_patch(0x78, "MENU_NO_REF", 0x0302),
    ];

    let (patched, warnings, report) =
        apply_seq_patches_menu_append(&seq, &patches, &table, load_base, 0xA4).unwrap();

    assert_eq!(report.original_size, 0xA0);
    assert_eq!(report.patched_size, 0xA4);
    assert_eq!(report.max_patched_size, 0xA4);
    assert_eq!(report.appended_entries, 2);
    assert_eq!(report.unique_appended_strings, 1);
    assert_eq!(report.appended_bytes, 4);
    assert_eq!(report.redirected_pointer_fields, 2);
    assert_eq!(report.unresolved_without_pointer, 1);
    assert_eq!(report.unresolved_multiple_pointers, 1);
    assert_eq!(report.unresolved_unaligned_pointer, 0);
    assert_eq!(report.unresolved_unsupported_context, 0);
    assert_eq!(report.unresolved_append_budget, 0);
    assert_eq!(report.fixed_slot_ff00, 2);
    assert_eq!(report.fixed_slot_ff01, 0);
    assert_eq!(report.fixed_slot_ff08, 0);
    assert_eq!(warnings.len(), 2);
    assert_eq!(&patched[0x08..0x0C], &(load_base + 0xA0).to_be_bytes());
    assert_eq!(&patched[0x18..0x1C], &(load_base + 0xA0).to_be_bytes());
    assert_eq!(&patched[0x28..0x2C], &(load_base + 0x70).to_be_bytes());
    assert_eq!(&patched[0x2C..0x30], &(load_base + 0x70).to_be_bytes());
    assert_eq!(&patched[0xA0..0xA4], &[0x03, 0x00, 0xFF, 0x00]);
}

#[test]
fn menu_append_leaves_a_unique_pointer_in_an_unknown_context_truncated() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x50];
    seq[0x00..0x04].copy_from_slice(&(load_base + 0x40u32).to_be_bytes());
    seq[0x40..0x42].copy_from_slice(&0xFF00u16.to_be_bytes());

    let (patched, warnings, report) = apply_seq_patches_menu_append(
        &seq,
        &[menu_overflow_patch(0x40, "MENU_UNKNOWN_CONTEXT", 0x0300)],
        &table,
        load_base,
        seq.len(),
    )
    .unwrap();

    assert_eq!(patched.len(), seq.len());
    assert_eq!(warnings.len(), 1);
    assert_eq!(report.appended_entries, 0);
    assert_eq!(report.unresolved_unsupported_context, 1);
    assert_eq!(report.fixed_slot_ff00, 1);
}

#[test]
fn menu_append_accepts_a_pointer_inside_a_file_pointer_table() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x80];
    for (field, target) in [(0x10, 0x50), (0x14, 0x58), (0x18, 0x60)] {
        seq[field..field + 4].copy_from_slice(&(load_base + target as u32).to_be_bytes());
        seq[target..target + 2].copy_from_slice(&0xFF00u16.to_be_bytes());
    }

    let (patched, warnings, report) = apply_seq_patches_menu_append(
        &seq,
        &[menu_overflow_patch(0x58, "MENU_TABLE_POINTER", 0x0300)],
        &table,
        load_base,
        0x84,
    )
    .unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.unresolved_unsupported_context, 0);
    assert_eq!(report.fixed_slot_ff00, 0);
    assert_eq!(&patched[0x14..0x18], &(load_base + 0x80).to_be_bytes());
    assert_eq!(&patched[0x80..0x84], &[0x03, 0x00, 0xFF, 0x00]);
}

#[test]
fn menu_append_stops_at_the_first_workspace_overflow() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0xC0];
    for (command, field, target) in [
        (0x00, 0x08, 0x80),
        (0x10, 0x18, 0x88),
        (0x20, 0x28, 0x90),
    ] {
        seq[command..command + 4].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
        seq[field..field + 4].copy_from_slice(&(load_base + target as u32).to_be_bytes());
        seq[target..target + 2].copy_from_slice(&0xFF00u16.to_be_bytes());
    }
    let patches = [
        menu_overflow_patch(0x80, "MENU_FITS", 0x0300),
        menu_overflow_patch(0x88, "MENU_FIRST_OVERFLOW", 0x0302),
        menu_overflow_patch(0x90, "MENU_LATE_DUPLICATE", 0x0300),
    ];

    let (patched, warnings, report) =
        apply_seq_patches_menu_append(&seq, &patches, &table, load_base, 0xC4).unwrap();

    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.unique_appended_strings, 1);
    assert_eq!(report.appended_bytes, 4);
    assert_eq!(report.unresolved_append_budget, 2);
    assert_eq!(report.fixed_slot_ff00, 2);
    assert_eq!(warnings.len(), 2);
    assert_eq!(&patched[0x08..0x0C], &(load_base + 0xC0).to_be_bytes());
    assert_eq!(&patched[0x18..0x1C], &(load_base + 0x88).to_be_bytes());
    assert_eq!(&patched[0x28..0x2C], &(load_base + 0x90).to_be_bytes());
}

#[test]
fn menu_ff01_chain_uses_only_proven_reclaimed_append_source_slots() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0xC0];
    seq[0x00..0x04].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
    seq[0x08..0x0C].copy_from_slice(&(load_base + 0x80u32).to_be_bytes());
    seq[0x8A..0x8C].copy_from_slice(&0xFF00u16.to_be_bytes());
    seq[0xA0..0xA2].copy_from_slice(&0x0500u16.to_be_bytes());
    for (index, word) in [0xFF01u16, 0x0021, 0x9C18].into_iter().enumerate() {
        let offset = 0xA2 + index * 2;
        seq[offset..offset + 2].copy_from_slice(&word.to_be_bytes());
    }
    let patches = [
        PatchEntry {
            offset: 0x80,
            orig_len: 12,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Ctrl(vec![0xFF00]),
            ],
            entry_id: "MENU_APPEND_SOURCE".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
        PatchEntry {
            offset: 0xA0,
            orig_len: 8,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18]),
            ],
            entry_id: "MENU_CHAIN_TARGET".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: true,
        },
    ];

    let (patched, warnings, report) = apply_seq_patches_menu_append(
        &seq,
        &patches,
        &table,
        load_base,
        0xD0,
    )
    .unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.ff01_chained_entries, 1);
    assert_eq!(report.ff01_continuation_bytes, 10);
    assert_eq!(report.reclaimed_source_bytes, 12);
    assert_eq!(
        (report.fixed_slot_ff00, report.fixed_slot_ff01, report.fixed_slot_ff08),
        (0, 0, 0)
    );
    assert_eq!(&patched[0x08..0x0C], &(load_base + 0xC0).to_be_bytes());
    assert_eq!(
        &patched[0xA0..0xA8],
        &[0x03, 0x00, 0xFF, 0x01, 0x00, 0x21, 0x60, 0x80]
    );
    assert_eq!(
        &patched[0x80..0x8A],
        &[0x03, 0x02, 0x03, 0x00, 0xFF, 0x01, 0x00, 0x21, 0x9C, 0x18]
    );
    assert_eq!(
        &patched[0xC0..0xCE],
        &[
            0x03, 0x00, 0x03, 0x02, 0x03, 0x00, 0x03, 0x02, 0x03, 0x00, 0x03, 0x02, 0xFF,
            0x00,
        ]
    );

    let mut unsafe_seq = seq;
    unsafe_seq[0x20..0x24].copy_from_slice(&(load_base + 0x82u32).to_be_bytes());
    let error = apply_seq_patches_menu_append(
        &unsafe_seq,
        &patches,
        &table,
        load_base,
        0xD0,
    )
    .unwrap_err();
    assert!(error.to_string().contains("원본 슬롯 내부"));
}

#[test]
fn menu_ff01_chain_places_larger_continuations_before_smaller_ones() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x100];
    for (command, field, target) in [(0x00, 0x08, 0x80), (0x20, 0x28, 0xA0)] {
        seq[command..command + 4].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
        seq[field..field + 4].copy_from_slice(&(load_base + target as u32).to_be_bytes());
    }
    seq[0x8E..0x90].copy_from_slice(&0xFF00u16.to_be_bytes());
    seq[0xA6..0xA8].copy_from_slice(&0xFF00u16.to_be_bytes());
    for target in [0xC0, 0xD0] {
        seq[target..target + 2].copy_from_slice(&0x0500u16.to_be_bytes());
        for (index, word) in [0xFF01u16, 0x0021, 0x9C18].into_iter().enumerate() {
            let offset = target + 2 + index * 2;
            seq[offset..offset + 2].copy_from_slice(&word.to_be_bytes());
        }
    }

    let patches = [
        PatchEntry {
            offset: 0x80,
            orig_len: 16,
            tokens: [
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Ctrl(vec![0xFF00]),
            ]
            .into(),
            entry_id: "MENU_APPEND_SOURCE_16".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
        PatchEntry {
            offset: 0xA0,
            orig_len: 8,
            tokens: [
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Ctrl(vec![0xFF00]),
            ]
            .into(),
            entry_id: "MENU_APPEND_SOURCE_8".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
        PatchEntry {
            offset: 0xC0,
            orig_len: 8,
            tokens: [
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18]),
            ]
            .into(),
            entry_id: "MENU_CHAIN_SMALL".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: true,
        },
        PatchEntry {
            offset: 0xD0,
            orig_len: 8,
            tokens: [
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18]),
            ]
            .into(),
            entry_id: "MENU_CHAIN_LARGE".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: true,
        },
    ];

    let (patched, warnings, report) = apply_seq_patches_menu_append(
        &seq,
        &patches,
        &table,
        load_base,
        0x120,
    )
    .unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.appended_entries, 2);
    assert_eq!(report.ff01_chained_entries, 2);
    assert_eq!(report.ff01_continuation_bytes, 24);
    assert_eq!(report.reclaimed_source_bytes, 24);
    assert_eq!(&patched[0xC4..0xC8], &(load_base + 0xA0).to_be_bytes());
    assert_eq!(&patched[0xD4..0xD8], &(load_base + 0x80).to_be_bytes());
}

#[test]
fn menu_continuation_bin_plan_backtracks_when_best_fit_fragments() {
    let arena = [0..6, 100..108, 200..210];
    let lengths = [6, 6, 4, 4, 4];
    assert!(plan_menu_continuation_bins_greedy(&arena, &lengths).is_none());
    let assignments = plan_menu_continuation_bins(&arena, &lengths).unwrap();
    let mut used = vec![0; arena.len()];
    for (length, bin_index) in lengths.into_iter().zip(assignments) {
        used[bin_index] += length;
    }

    assert_eq!(used, vec![6, 8, 10]);
}

#[test]
fn menu_ff01_chain_deduplicates_identical_continuations() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0xC0];
    seq[0x00..0x04].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
    seq[0x08..0x0C].copy_from_slice(&(load_base + 0x80u32).to_be_bytes());
    seq[0x86..0x88].copy_from_slice(&0xFF00u16.to_be_bytes());
    for target in [0x90, 0xA0] {
        seq[target..target + 2].copy_from_slice(&0x0500u16.to_be_bytes());
        for (index, word) in [0xFF01u16, 0x0021, 0x9C18].into_iter().enumerate() {
            let offset = target + 2 + index * 2;
            seq[offset..offset + 2].copy_from_slice(&word.to_be_bytes());
        }
    }
    let chain_tokens = || {
        vec![
            TextToken::Tile(0x0300),
            TextToken::Tile(0x0302),
            TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18]),
        ]
    };
    let patches = [
        PatchEntry {
            offset: 0x80,
            orig_len: 8,
            tokens: [
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Ctrl(vec![0xFF00]),
            ]
            .into(),
            entry_id: "MENU_APPEND_SOURCE_8".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
        PatchEntry {
            offset: 0x90,
            orig_len: 8,
            tokens: chain_tokens(),
            entry_id: "MENU_CHAIN_DUPLICATE_A".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: true,
        },
        PatchEntry {
            offset: 0xA0,
            orig_len: 8,
            tokens: chain_tokens(),
            entry_id: "MENU_CHAIN_DUPLICATE_B".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: true,
        },
    ];

    let (patched, warnings, report) = apply_seq_patches_menu_append(
        &seq,
        &patches,
        &table,
        load_base,
        0xCC,
    )
    .unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.ff01_chained_entries, 2);
    assert_eq!(report.ff01_unique_continuations, 1);
    assert_eq!(report.ff01_continuation_bytes, 8);
    assert_eq!(report.reclaimed_source_bytes, 8);
    assert_eq!(&patched[0x94..0x98], &(load_base + 0x80).to_be_bytes());
    assert_eq!(&patched[0xA4..0xA8], &(load_base + 0x80).to_be_bytes());
}

#[test]
fn menu_preserve_full_becomes_a_noop_when_retranslation_fits() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x20];
    seq[0x10..0x12].copy_from_slice(&0x0500u16.to_be_bytes());
    for (index, word) in [0xFF01u16, 0x0021, 0x9C18].into_iter().enumerate() {
        let offset = 0x12 + index * 2;
        seq[offset..offset + 2].copy_from_slice(&word.to_be_bytes());
    }
    let patch = PatchEntry {
        offset: 0x10,
        orig_len: 8,
        tokens: vec![
            TextToken::Tile(0x0300),
            TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18]),
        ],
        entry_id: "MENU_PRESERVE_NOW_FITS".to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: true,
    };

    let (patched, warnings, report) =
        apply_seq_patches_menu_append(&seq, &[patch], &table, load_base, seq.len()).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.ff01_chained_entries, 0);
    assert_eq!(report.ff01_continuation_bytes, 0);
    assert_eq!(report.reclaimed_source_bytes, 0);
    assert_eq!(
        &patched[0x10..0x18],
        &[0x03, 0x00, 0xFF, 0x01, 0x00, 0x21, 0x9C, 0x18]
    );
}

#[test]
fn menu_ff00_preserve_full_relocates_into_the_shared_reclaimed_arena() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x80];
    for (command, field, target) in [(0x00, 0x08, 0x40), (0x10, 0x18, 0x50)] {
        seq[command..command + 4].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
        seq[field..field + 4].copy_from_slice(&(load_base + target as u32).to_be_bytes());
    }
    seq[0x46..0x48].copy_from_slice(&0xFF00u16.to_be_bytes());
    seq[0x52..0x54].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patches = [
        PatchEntry {
            offset: 0x40,
            orig_len: 8,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Ctrl(vec![0xFF00]),
            ],
            entry_id: "MENU_APPEND_ARENA_SOURCE".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
        PatchEntry {
            offset: 0x50,
            orig_len: 4,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0300),
                TextToken::Ctrl(vec![0xFF00]),
            ],
            entry_id: "MENU_FF00_PRESERVE_FULL".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: true,
        },
    ];

    let (patched, warnings, report) =
        apply_seq_patches_menu_append(&seq, &patches, &table, load_base, 0x8A).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.direct_relocated_entries, 1);
    assert_eq!(report.direct_unique_relocations, 1);
    assert_eq!(report.direct_relocated_bytes, 8);
    assert_eq!(report.required_preserve_full_relocated_entries, 1);
    assert_eq!(report.auto_relocated_entries, 0);
    assert_eq!(report.redirected_pointer_fields, 2);
    assert_eq!(report.reclaimed_source_bytes, 12);
    assert_eq!((report.fixed_slot_ff00, report.fixed_slot_ff01), (0, 0));
    assert_eq!(&patched[0x08..0x0C], &(load_base + 0x80).to_be_bytes());
    assert_eq!(&patched[0x18..0x1C], &(load_base + 0x40).to_be_bytes());
    assert_eq!(
        &patched[0x40..0x48],
        &[0x03, 0x00, 0x03, 0x02, 0x03, 0x00, 0xFF, 0x00]
    );
    assert_eq!(
        &patched[0x80..0x8A],
        &[0x03, 0x00, 0x03, 0x02, 0x03, 0x00, 0x03, 0x02, 0xFF, 0x00]
    );
}

#[test]
fn menu_direct_relocation_automatically_promotes_later_safe_overflows() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0xA0];
    for (command, field, target) in [(0x00, 0x08, 0x60), (0x10, 0x18, 0x68)] {
        seq[command..command + 4].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
        seq[field..field + 4].copy_from_slice(&(load_base + target as u32).to_be_bytes());
        seq[target + 6..target + 8].copy_from_slice(&0xFF00u16.to_be_bytes());
    }
    let make_patch = |offset: usize, entry_id: &str, last_tile: u16| PatchEntry {
        offset,
        orig_len: 8,
        tokens: vec![
            TextToken::Tile(0x0300),
            TextToken::Tile(0x0302),
            TextToken::Tile(0x0300),
            TextToken::Tile(last_tile),
            TextToken::Ctrl(vec![0xFF00]),
        ],
        entry_id: entry_id.to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: false,
    };
    let patches = [
        make_patch(0x60, "MENU_APPEND_PREFIX", 0x0300),
        make_patch(0x68, "MENU_AUTO_RELOCATE", 0x0302),
    ];

    let (patched, warnings, report) =
        apply_seq_patches_menu_append(&seq, &patches, &table, load_base, 0xAA).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.appended_entries, 1);
    assert_eq!(report.direct_relocated_entries, 1);
    assert_eq!(report.required_preserve_full_relocated_entries, 0);
    assert_eq!(report.auto_relocated_entries, 1);
    assert_eq!(report.unresolved_append_budget, 0);
    assert_eq!(report.unresolved_reclaim_safety, 0);
    assert_eq!(report.unresolved_arena_layout, 0);
    assert_eq!((report.fixed_slot_ff00, report.fixed_slot_ff01), (0, 0));
    assert_eq!(&patched[0x08..0x0C], &(load_base + 0xA0).to_be_bytes());
    assert_eq!(&patched[0x18..0x1C], &(load_base + 0x60).to_be_bytes());
    assert_eq!(
        &patched[0x60..0x6A],
        &[0x03, 0x00, 0x03, 0x02, 0x03, 0x00, 0x03, 0x02, 0xFF, 0x00]
    );
}

#[test]
fn menu_ff00_preserve_full_rejects_an_unproven_pointer() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x20];
    seq[0x12..0x14].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patch = PatchEntry {
        offset: 0x10,
        orig_len: 4,
        tokens: vec![
            TextToken::Tile(0x0300),
            TextToken::Tile(0x0302),
            TextToken::Ctrl(vec![0xFF00]),
        ],
        entry_id: "MENU_FF00_UNPROVEN".to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: true,
    };

    let error =
        apply_seq_patches_menu_append(&seq, &[patch], &table, load_base, seq.len()).unwrap_err();
    assert!(error.to_string().contains("원본 시작 포인터가 없음"));
}

#[test]
fn menu_direct_preserve_full_rejects_ambiguous_unaligned_and_unknown_pointers() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let make_patch = || PatchEntry {
        offset: 0x30,
        orig_len: 4,
        tokens: vec![
            TextToken::Tile(0x0300),
            TextToken::Tile(0x0302),
            TextToken::Ctrl(vec![0xFF00]),
        ],
        entry_id: "MENU_DIRECT_UNPROVEN".to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: true,
    };
    let pointer = (load_base + 0x30u32).to_be_bytes();

    let mut ambiguous = vec![0u8; 0x40];
    for (command, field) in [(0x00, 0x08), (0x10, 0x18)] {
        ambiguous[command..command + 4].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
        ambiguous[field..field + 4].copy_from_slice(&pointer);
    }
    ambiguous[0x32..0x34].copy_from_slice(&0xFF00u16.to_be_bytes());
    let error = apply_seq_patches_menu_append(
        &ambiguous,
        &[make_patch()],
        &table,
        load_base,
        ambiguous.len(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("포인터가 유일하지 않음"));

    let mut unaligned = vec![0u8; 0x40];
    unaligned[0x01..0x05].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
    unaligned[0x09..0x0D].copy_from_slice(&pointer);
    unaligned[0x32..0x34].copy_from_slice(&0xFF00u16.to_be_bytes());
    let error = apply_seq_patches_menu_append(
        &unaligned,
        &[make_patch()],
        &table,
        load_base,
        unaligned.len(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("포인터가 4바이트 비정렬임"));

    let mut unsupported = vec![0u8; 0x40];
    unsupported[0x00..0x04].copy_from_slice(&pointer);
    unsupported[0x32..0x34].copy_from_slice(&0xFF00u16.to_be_bytes());
    let error = apply_seq_patches_menu_append(
        &unsupported,
        &[make_patch()],
        &table,
        load_base,
        unsupported.len(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("포인터 문맥이 지원되지 않음"));
}

#[test]
fn menu_ff08_preserve_full_uses_the_same_proven_direct_relocation_path() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x60];
    seq[0x00..0x04].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
    seq[0x08..0x0C].copy_from_slice(&(load_base + 0x40u32).to_be_bytes());
    seq[0x40..0x42].copy_from_slice(&0x0500u16.to_be_bytes());
    for (index, word) in [0xFF08u16, 0x0021, 0x9C00].into_iter().enumerate() {
        let offset = 0x42 + index * 2;
        seq[offset..offset + 2].copy_from_slice(&word.to_be_bytes());
    }
    let patch = PatchEntry {
        offset: 0x40,
        orig_len: 8,
        tokens: vec![
            TextToken::Tile(0x0300),
            TextToken::Tile(0x0302),
            TextToken::Ctrl(vec![0xFF08, 0x0021, 0x9C00]),
        ],
        entry_id: "MENU_FF08_PRESERVE_FULL".to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: true,
    };

    let (patched, warnings, report) =
        apply_seq_patches_menu_append(&seq, &[patch], &table, load_base, 0x6A).unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.direct_relocated_entries, 1);
    assert_eq!(report.required_preserve_full_relocated_entries, 1);
    assert_eq!(report.fixed_slot_ff08, 0);
    assert_eq!(&patched[0x08..0x0C], &(load_base + 0x60).to_be_bytes());
    assert_eq!(
        &patched[0x60..0x6A],
        &[0x03, 0x00, 0x03, 0x02, 0xFF, 0x08, 0x00, 0x21, 0x9C, 0x00]
    );
}

#[test]
fn menu_ff00_preserve_full_that_fits_needs_no_pointer() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x20];
    seq[0x12..0x14].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patch = PatchEntry {
        offset: 0x10,
        orig_len: 4,
        tokens: vec![TextToken::Tile(0x0300), TextToken::Ctrl(vec![0xFF00])],
        entry_id: "MENU_FF00_NOW_FITS".to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: true,
    };

    let (patched, warnings, report) =
        apply_seq_patches_menu_append(&seq, &[patch], &table, load_base, seq.len()).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(report.direct_relocated_entries, 0);
    assert_eq!(report.reclaimed_source_bytes, 0);
    assert_eq!(&patched[0x10..0x14], &[0x03, 0x00, 0xFF, 0x00]);
}

#[test]
fn menu_append_rejects_a_changed_terminal_control() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let mut seq = vec![0u8; 0x50];
    seq[0x00..0x04].copy_from_slice(&[0x84, 0x0C, 0x00, 0x34]);
    seq[0x04..0x08].copy_from_slice(&[0x00, 0x01, 0x00, 0x01]);
    seq[0x08..0x0C].copy_from_slice(&(load_base + 0x40u32).to_be_bytes());
    seq[0x40..0x42].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patch = PatchEntry {
        offset: 0x40,
        orig_len: 2,
        tokens: vec![TextToken::Tile(0x0300), TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18])],
        entry_id: "MENU_CHANGED_TERMINAL".to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: false,
    };

    let error =
        apply_seq_patches_menu_append(&seq, &[patch], &table, load_base, 0x60).unwrap_err();

    assert!(error.to_string().contains("종료 제어코드가 다름"));
}

#[test]
fn menu_fixed_slot_fallback_preserves_ff01_and_ff08_terminal_tails() {
    let table = make_test_table();
    let load_base = 0x0021_6000;

    let terminals: [[u16; 3]; 2] = [
        [0xFF01, 0x0021, 0x9C18],
        [0xFF08, 0x0021, 0x9C00],
    ];
    for (index, terminal) in terminals.into_iter().enumerate() {
        let mut seq = vec![0u8; 0x20];
        seq[0x10..0x12].copy_from_slice(&0x0500u16.to_be_bytes());
        for (word_index, word) in terminal.into_iter().enumerate() {
            let offset = 0x12 + word_index * 2;
            seq[offset..offset + 2].copy_from_slice(&word.to_be_bytes());
        }
        let patch = PatchEntry {
            offset: 0x10,
            orig_len: 8,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Ctrl(terminal.to_vec()),
            ],
            entry_id: format!("MENU_TERMINAL_{index}"),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        };

        let (patched, warnings, report) =
            apply_seq_patches_menu_append(&seq, &[patch], &table, load_base, seq.len()).unwrap();

        assert_eq!(warnings.len(), 1);
        assert_eq!(report.unresolved_without_pointer, 1);
        assert_eq!(
            (report.fixed_slot_ff00, report.fixed_slot_ff01, report.fixed_slot_ff08),
            if index == 0 { (0, 1, 0) } else { (0, 0, 1) }
        );
        assert_eq!(&patched[0x10..0x12], &0x0300u16.to_be_bytes());
        assert_eq!(
            &patched[0x12..0x18],
            &terminal
                .into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn menu_external_continuation_preserves_all_supported_terminals_without_root_pointers() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let external_base = 0x25E2_4980;
    let mut seq = vec![0u8; 0x40];
    seq[0x14..0x16].copy_from_slice(&0xFF00u16.to_be_bytes());
    for (offset, terminal) in [
        (0x22usize, [0xFF01u16, 0x0021, 0x9C18]),
        (0x32usize, [0xFF08u16, 0x0021, 0x9C00]),
    ] {
        for (index, word) in terminal.into_iter().enumerate() {
            seq[offset + index * 2..offset + index * 2 + 2]
                .copy_from_slice(&word.to_be_bytes());
        }
    }
    // FF08이 원본에서 재개하는 바로 다음 엔트리. 재배치 뒤에도 이 엔트리의
    // 주소와 바이트가 모두 유지돼야 한다.
    seq[0x38..0x3c].copy_from_slice(&[0x03, 0x06, 0xFF, 0x00]);
    let patches = vec![
        PatchEntry {
            offset: 0x10,
            orig_len: 6,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Tile(0x0304),
                TextToken::Ctrl(vec![0xFF00]),
            ],
            entry_id: "MENU_EXTERNAL_FF00".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
        PatchEntry {
            offset: 0x20,
            orig_len: 8,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0302),
                TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18]),
            ],
            entry_id: "MENU_EXTERNAL_FF01".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
        PatchEntry {
            offset: 0x30,
            orig_len: 8,
            tokens: vec![
                TextToken::Tile(0x0300),
                TextToken::Tile(0x0304),
                TextToken::Ctrl(vec![0xFF08, 0x0021, 0x9C00]),
            ],
            entry_id: "MENU_EXTERNAL_FF08".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        },
    ];

    let (patched, warnings, report, external) =
        apply_seq_patches_menu_append_with_external_continuation(
            &seq,
            &patches,
            &table,
            load_base,
            seq.len(),
            external_base,
        )
        .unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.external_chained_entries, 3);
    assert_eq!(report.external_unique_continuations, 3);
    // FF00/FF01 종결 continuation은 본문 + 종결 토큰뿐이고, FF08 종결에만
    // 원본 재개점으로 가는 복귀 점프 6B가 더 붙는다.
    assert_eq!(report.external_continuation_bytes, 24 + 6);
    assert_eq!(
        (report.fixed_slot_ff00, report.fixed_slot_ff01, report.fixed_slot_ff08),
        (0, 0, 0)
    );
    assert_eq!(
        &patched[0x10..0x16],
        &[0xFF, 0x01, 0x25, 0xE2, 0x49, 0x80]
    );
    assert_eq!(
        &patched[0x20..0x28],
        &[0x03, 0x00, 0xFF, 0x01, 0x25, 0xE2, 0x49, 0x88]
    );
    assert_eq!(
        &patched[0x30..0x38],
        &[0x03, 0x00, 0xFF, 0x01, 0x25, 0xE2, 0x49, 0x90]
    );
    assert_eq!(&patched[0x38..0x3c], &[0x03, 0x06, 0xFF, 0x00]);
    assert_eq!(external.target_address, external_base);
    assert_eq!(
        external.bytes,
        [
            0x03, 0x00, 0x03, 0x02, 0x03, 0x04, 0xFF, 0x00, 0x03, 0x02, 0xFF, 0x01,
            0x00, 0x21, 0x9C, 0x18, 0x03, 0x04, 0xFF, 0x08, 0x00, 0x21, 0x9C, 0x00,
            // FF08은 복귀주소로 토큰 다음 바이트를 push하는 call이다. 재배치로
            // 인접성이 끊기므로 원본 재개점(0x30 + 8 = 0x38, load_base 0x216000)
            // 절대주소로 가는 FF01을 붙여 복귀 목적지를 고정한다.
            0xFF, 0x01, 0x00, 0x21, 0x60, 0x38,
        ]
    );
}

#[test]
fn menu_external_continuation_places_padding_after_the_root_jump() {
    let table = make_test_table();
    let load_base = 0x0021_6000;
    let external_base = 0x25E2_4CFE;
    let mut seq = vec![0u8; 0x30];
    seq[0x20..0x22].copy_from_slice(&0xFF00u16.to_be_bytes());
    let patch = PatchEntry {
        offset: 0x10,
        orig_len: 18,
        tokens: vec![
            TextToken::Tile(0x0300),
            TextToken::Tile(0x0302),
            TextToken::Tile(0x0080),
            TextToken::Ctrl(vec![0xFF0F, 0x3818]),
            TextToken::Ctrl(vec![0xFF11, 0x0000]),
            TextToken::Tile(0x0000),
            TextToken::Tile(0x0080),
            TextToken::Ctrl(vec![0xFF00]),
        ],
        entry_id: "MENU_EXTERNAL_CONTROL_BOUNDARY".to_string(),
        replacements: None,
        no_pad: true,
        preserve_full: false,
    };

    let (patched, warnings, report, external) =
        apply_seq_patches_menu_append_with_external_continuation(
            &seq,
            &[patch],
            &table,
            load_base,
            seq.len(),
            external_base,
        )
        .unwrap();

    assert!(warnings.is_empty());
    assert_eq!(report.external_chained_entries, 1);
    assert_eq!(
        &patched[0x10..0x22],
        &[
            0x03, 0x00, 0x03, 0x02, 0x00, 0x80, 0xFF, 0x0F, 0x38, 0x18, 0xFF, 0x01,
            0x25, 0xE2, 0x4C, 0xFE, 0x00, 0x80,
        ]
    );
    assert_eq!(
        external.bytes,
        [0xFF, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0xFF, 0x00]
    );
}

#[test]
fn encode_tokens_text_only() {
    let table = make_test_table();
    let tokens = vec![TextToken::Text("가나".to_string())];
    let result = encode_tokens(&tokens, &table).unwrap();
    // 가=0x0300, 나=0x0302, big-endian
    assert_eq!(result, vec![0x03, 0x00, 0x03, 0x02]);
}

#[test]
fn encode_tokens_with_newline() {
    let table = make_test_table();
    let tokens = vec![
        TextToken::Text("가".to_string()),
        TextToken::Newline,
        TextToken::Text("나".to_string()),
    ];
    let result = encode_tokens(&tokens, &table).unwrap();
    // 가=0x0300, FF02(줄바꿈), 나=0x0302
    assert_eq!(result, vec![0x03, 0x00, 0xFF, 0x02, 0x03, 0x02]);
}

#[test]
fn encode_tokens_with_ctrl() {
    let table = make_test_table();
    let tokens = vec![
        TextToken::Text("가".to_string()),
        TextToken::Ctrl(vec![0xFF05, 0x0770]),
    ];
    let result = encode_tokens(&tokens, &table).unwrap();
    // 가=0x0300, FF05, 0770
    assert_eq!(result, vec![0x03, 0x00, 0xFF, 0x05, 0x07, 0x70]);
}

#[test]
fn encode_tokens_with_tile() {
    let table = make_test_table();
    let tokens = vec![TextToken::Tile(0x0080), TextToken::Text("가".to_string())];
    let result = encode_tokens(&tokens, &table).unwrap();
    assert_eq!(result, vec![0x00, 0x80, 0x03, 0x00]);
}

#[test]
fn encode_tokens_unknown_char_errors() {
    let table = make_test_table();
    // 'ㅎ' (jamo) 미등록 시 에러
    let tokens = vec![TextToken::Text("\u{FFFF}".to_string())];
    assert!(encode_tokens(&tokens, &table).is_err());
}

#[test]
fn encode_tokens_empty() {
    let table = make_test_table();
    let tokens: Vec<TextToken> = vec![];
    let result = encode_tokens(&tokens, &table).unwrap();
    assert!(result.is_empty());
}

#[test]
fn truncate_pads_before_terminal_when_body_is_short() {
    let table = make_test_table();
    let tokens = vec![TextToken::Tile(0x0300), TextToken::Ctrl(vec![0xFF00])];
    let result = truncate_tokens_preserving_terminal(&tokens, &table, 10, "WITHIN_BUDGET").unwrap();
    assert_eq!(
        result,
        vec![0x03, 0x00, 0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0xFF, 0x00]
    );
}

#[test]
fn truncate_preserves_control_code_boundary() {
    let table = make_test_table();
    // FF06은 파라미터 2개 (4바이트) -> 제어코드 전체 = 6바이트
    // 글리프(2) + FF06+params(6) + 글리프(2) + FF00(2) = 12바이트
    let tokens = vec![
        TextToken::Tile(0x0300),
        TextToken::Ctrl(vec![0xFF06, 0x0001, 0x0002]),
        TextToken::Tile(0x0302),
        TextToken::Ctrl(vec![0xFF00]),
    ];
    let result = truncate_tokens_preserving_terminal(&tokens, &table, 8, "CTRL_BOUNDARY").unwrap();
    assert_eq!(result, vec![0x03, 0x00, 0x00, 0x80, 0x00, 0x80, 0xFF, 0x00]);
    assert!(result.ends_with(&[0xFF, 0x00]));
}

#[test]
fn truncate_ff06_fits_exactly() {
    let table = make_test_table();
    // FF06은 파라미터 2개 -> 전체 6바이트
    // 글리프(2) + FF06+params(6) + FF00(2) = 10바이트 필요
    let tokens = vec![
        TextToken::Tile(0x0300),
        TextToken::Ctrl(vec![0xFF06, 0x0001, 0x0002]),
        TextToken::Tile(0x0302),
        TextToken::Ctrl(vec![0xFF00]),
    ];
    let result = truncate_tokens_preserving_terminal(&tokens, &table, 10, "FF06_EXACT").unwrap();
    assert_eq!(
        result,
        vec![0x03, 0x00, 0xFF, 0x06, 0x00, 0x01, 0x00, 0x02, 0xFF, 0x00]
    );
}

#[test]
fn truncate_max_len_very_small() {
    let table = make_test_table();
    // max_len=2: FF00 종료자만 들어갈 수 있음 (budget=0)
    let tokens = vec![
        TextToken::Tile(0x0300),
        TextToken::Tile(0x0302),
        TextToken::Ctrl(vec![0xFF00]),
    ];
    let result = truncate_tokens_preserving_terminal(&tokens, &table, 2, "ONLY_END").unwrap();
    assert_eq!(result, vec![0xFF, 0x00]);
}

#[test]
fn truncate_max_len_zero() {
    let table = make_test_table();
    let tokens = vec![TextToken::Tile(0x0300), TextToken::Ctrl(vec![0xFF00])];
    let error = truncate_tokens_preserving_terminal(&tokens, &table, 0, "ZERO_SLOT").unwrap_err();
    assert!(error.to_string().contains("종결 제어"));
}

#[test]
fn truncate_only_terminator() {
    let table = make_test_table();
    // 입력이 FF00만인 경우
    let tokens = vec![TextToken::Ctrl(vec![0xFF00])];
    let result =
        truncate_tokens_preserving_terminal(&tokens, &table, 2, "ONLY_TERMINATOR").unwrap();
    assert_eq!(result, vec![0xFF, 0x00]);
}

#[test]
fn truncate_preserves_ff01_terminal_and_both_parameters() {
    let table = make_test_table();
    let tokens = vec![
        TextToken::Tile(0x0300),
        TextToken::Tile(0x0302),
        TextToken::Ctrl(vec![0xFF01, 0x0021, 0x9C18]),
    ];

    let result = truncate_tokens_preserving_terminal(&tokens, &table, 8, "MENU_FF01").unwrap();

    assert_eq!(result, vec![0x03, 0x00, 0xFF, 0x01, 0x00, 0x21, 0x9C, 0x18]);
}

#[test]
fn truncate_preserves_ff08_terminal_and_both_parameters() {
    let table = make_test_table();
    let tokens = vec![
        TextToken::Tile(0x0300),
        TextToken::Tile(0x0302),
        TextToken::Ctrl(vec![0xFF08, 0x0021, 0x9C00]),
    ];

    let result = truncate_tokens_preserving_terminal(&tokens, &table, 8, "MENU_FF08").unwrap();

    assert_eq!(result, vec![0x03, 0x00, 0xFF, 0x08, 0x00, 0x21, 0x9C, 0x00]);
}

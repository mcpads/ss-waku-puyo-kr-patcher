use super::*;

#[test]
fn measure_plain_text() {
    let lines = measure_lines("안녕하세요");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].tile_count, 5);
}

#[test]
fn measure_with_ctrl() {
    let lines = measure_lines("{ctrl:FF0F:3F2C}{ctrl:FF06:0020:00B0}아르르\n「후~");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].tile_count, 3); // 아르르
    assert_eq!(lines[1].tile_count, 3); // 「후~
}

#[test]
fn measure_with_tile() {
    let lines = measure_lines("가{tile:0080}나");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].tile_count, 3); // 가 + tile + 나
}

#[test]
fn measure_ff02_separator() {
    let lines = measure_lines("가나다{ctrl:FF02}라마바");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].tile_count, 3);
    assert_eq!(lines[1].tile_count, 3);
}

#[test]
fn measure_ff05_page_break() {
    // FF05:0770 = 페이지 구분 → 두 페이지로 분리
    let lines = measure_lines("가나다{ctrl:FF05:0770}{ctrl:FF1A}라마바{ctrl:FF00}");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].tile_count, 3); // 가나다
    assert_eq!(lines[1].tile_count, 3); // 라마바
}

#[test]
fn measure_ff05_single_page() {
    // FF05 뒤에 빈 내용만 → 1줄
    let lines = measure_lines("가나다{ctrl:FF05:0770}{ctrl:FF00}");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].tile_count, 3);
}

#[test]
fn multipage_no_false_positive() {
    // 이전 버그: FF05 파라미터 미매치 → 다음 페이지 화자명이 이전 줄에 합쳐짐
    let text = "화자1\n「대사가 있습니다{ctrl:FF05:0770}{ctrl:FF1A}화자2\n「짧은 대사{ctrl:FF00}";
    let violations = check_entry("TEST", "TEST.MES", text, 17, None);
    assert!(violations.is_empty(), "멀티페이지 거짓 양성 없어야 함: {:?}", violations);
}

#[test]
fn check_entry_overflow() {
    let violations = check_entry(
        "TEST_001",
        "TEST.MES",
        "가나다라마바사아자차카타파하한글뿌요",
        17,
        None,
    );
    assert_eq!(violations.len(), 1);
    match &violations[0].kind {
        ViolationKind::LineOverflow {
            tile_count, limit, ..
        } => {
            assert_eq!(*tile_count, 18);
            assert_eq!(*limit, 17);
        }
    }
}

#[test]
fn check_entry_jp_baseline() {
    // JP가 20타일이면 KO 20타일도 OK (JP가 이미 넘으니까)
    let violations = check_entry(
        "TEST_002",
        "TEST.MES",
        "가나다라마바사아자차카타파하한글뿌요던전", // 20타일
        17,
        Some("あいうえおかきくけこさしすせそたちつてと"), // 20타일
    );
    assert!(violations.is_empty());
}

#[test]
fn fixed_width_check_does_not_inherit_source_overflow() {
    let dump = ScriptDump {
        source: "FIXTURE.MES".to_string(),
        source_md5: "fixture".to_string(),
        entries: vec![crate::text::script::ScriptEntry {
            id: "FIXTURE_P000".to_string(),
            offset: "0x0000".to_string(),
            raw_hex: String::new(),
            text: "あいうえおかきくけこさしすせそたちつてと".to_string(),
            ko: Some("가나다라마바사아자차카타파하한글뿌요던".to_string()),
            status: Default::default(),
            review_status: Default::default(),
            notes: String::new(),
            replacements: Vec::new(),
            no_pad: false,
            preserve_full: false,
        }],
        filtered: Vec::new(),
    };

    assert!(check_script(&dump, DEFAULT_LINE_WIDTH).is_empty());
    assert_eq!(
        check_script_at_fixed_width(&dump, DEFAULT_LINE_WIDTH).len(),
        1
    );
    assert_eq!(
        compute_stats_at_fixed_width(&[&dump], DEFAULT_LINE_WIDTH).overflow_lines,
        1
    );
}

#[test]
fn check_entry_within_limit() {
    let violations = check_entry(
        "TEST_003",
        "TEST.MES",
        "가나다라마바사아자차카",
        17,
        None,
    );
    assert!(violations.is_empty());
}

#[test]
fn newline_splits_correctly() {
    let lines = measure_lines("짧은줄\n이것은아주긴줄이에요정말로매우매우길다");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].tile_count, 3);
    assert_eq!(lines[1].tile_count, 19);
}

#[test]
fn menu_description_surface_keeps_its_measured_width() {
    // MENU `[Z]설명` 박스는 대사 박스보다 한 칸 넓다 (실측: 내부 x18..333, 텍스트 x24).
    assert_eq!(
        effective_width_for_source("MENU.SEQ", DEFAULT_LINE_WIDTH),
        MENU_LINE_WIDTH
    );
    assert_eq!(MENU_LINE_WIDTH, DEFAULT_LINE_WIDTH + 1);

    // --max-width를 낮춰 진단해도 표면 실측 폭은 유지한다.
    assert_eq!(effective_width_for_source("MENU.SEQ", 16), MENU_LINE_WIDTH);

    // 대사 표면은 기본 폭을 그대로 쓴다.
    assert_eq!(
        effective_width_for_source("FIRE_COM.MES", DEFAULT_LINE_WIDTH),
        DEFAULT_LINE_WIDTH
    );
}

#[test]
fn menu_page_break_blocks_split_pages() {
    // MENU 설명의 페이지 전환은 엔트리 밖 공유 블록에 있다. 두 목적지만 글리프 0개에
    // FF05를 담은 순수 페이지 전환이며, 체커는 이를 줄/페이지 경계로 인식해야 한다.
    let ko = "주먹을 연속으로 내질러\n전방 가까이 있는 적 1체에게\
              {ctrl:FF08:00219C00}타격 피해를 주는 기술{ctrl:FF01:00219C18}";
    let lines = measure_lines(ko);
    let widths: Vec<usize> = lines.iter().map(|l| l.tile_count).collect();
    assert_eq!(widths, vec![12, 16, 12]);

    // 경계로 인식하지 못하면 두 페이지가 한 줄로 이어붙어 폭을 넘긴다.
    assert!(widths.iter().all(|w| *w <= MENU_LINE_WIDTH));
}

#[test]
fn menu_shared_phrase_targets_are_not_page_breaks() {
    // FF01/FF08의 나머지 목적지는 글리프 17~38개를 가진 공유 문구 조각이라
    // 페이지가 아니다. 경계로 오인하면 실제 초과를 놓친다.
    let ko = "앞부분{ctrl:FF01:0022C630}뒷부분";
    let lines = measure_lines(ko);
    assert_eq!(lines.len(), 1, "공유 문구 조각은 줄을 나누지 않는다");
    assert_eq!(lines[0].tile_count, 6);
}

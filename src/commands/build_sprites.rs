//! SPR 스프라이트 패치 함수 (Stage 5).
//!
//! `cmd_build`에서 각 SPR 파일의 패치 로직만 분리.
//! 파일 추출/압축/디스크 쓰기는 `cmd_build`에서 수행.

use std::path::Path;

use anyhow::{Context, Result};

use wakuwaku_puyo::font::sprite;
use wakuwaku_puyo::font::sprite::GradientAxis;

/// CSFONT.SPR: 던전 이름 8개 패치.
pub fn patch_csfont(data: &mut [u8], font: &fontdue::Font) -> Result<()> {
    let csfont_names: &[&str] = &[
        "뿌요뿌요 던전",
        "파이어 마운틴",
        "스타라이트 스테이지",
        "워터 파라다이스",
        "호러 하우스",
        "원더 정글",
        "얼티밋 타워",
        "놀이공원 안",
    ];

    let block_size = 96 * 16 / 2; // 768 bytes per block
    let header_size = 64;

    for (i, name) in csfont_names.iter().enumerate() {
        let offset = header_size + (i + 1) * block_size; // blocks 1-8
        // 텍스트 길이에 따라 폰트 크기 조정
        let char_count = name.chars().count();
        let font_size = if char_count > 8 { 10.5 }
            else if char_count > 6 { 12.0 }
            else { 13.5 };
        let bitmap = sprite::render_text_sprite_aligned(
            font, name, 96, 16, font_size,
            0,  // bg = pal[0]
            2,  // outline = pal[2]
            11, // fill = pal[11]
            sprite::HAlign::Center,
            sprite::VAlign::Top(1),
        );
        sprite::patch_spr_block(data, offset, &bitmap)
            .with_context(|| format!("CSFONT 블록 {} 패치 실패", i + 1))?;
    }

    Ok(())
}

/// SAVE_16.SPR: 에러 메시지 + 확인 버튼 + 저장 메시지 패치.
pub fn patch_save16(data: &mut [u8], font: &fontdue::Font) -> Result<()> {
    let save16_msgs: &[&str] = &[
        "데이터 없음",
        "메모리 부족",
        "카트리지 미삽입",
        "초기화 안 됨",
    ];

    let header_size = 32;
    let bpr = 64; // 128px / 2
    let block_height = 16;
    let start_y = 354;

    for (i, msg) in save16_msgs.iter().enumerate() {
        let y = start_y + i * block_height;
        let offset = header_size + y * bpr;
        let mut bitmap = sprite::render_text_sprite(
            font, msg, 128, block_height, 12.0,
            0, 2, 7,
        );
        sprite::apply_lr_swap(&mut bitmap, 128, block_height, 64);
        sprite::patch_spr_block(data, offset, &bitmap)
            .with_context(|| format!("SAVE_16 라인 {} 패치 실패", i + 1))?;
    }

    // 예/아니오 확인 버튼 (48×11, 10px 우측 시프트 + [R24|L24] swap)
    let confirm_labels: &[(&str, usize)] = &[
        ("예",     0x2FD0), // はい
        ("아니오", 0x3150), // いいえ
    ];
    let confirm_shift_bytes = 5; // 10px / 2 (4bpp)
    let confirm_bpr = 24;
    for (label, abs_offset) in confirm_labels {
        let mut bitmap = sprite::render_text_sprite(
            font, label, 48, 11, 10.0,
            0, 2, 7,
        );
        for row in 0..11 {
            let s = row * confirm_bpr;
            bitmap[s..s + confirm_bpr].rotate_right(confirm_shift_bytes);
            bitmap[s..s + confirm_shift_bytes].fill(0);
        }
        sprite::apply_lr_swap(&mut bitmap, 48, 11, 24);
        sprite::patch_spr_block(data, *abs_offset, &bitmap)
            .with_context(|| format!("SAVE_16 '{}' 패치 실패", label))?;
    }

    // 저장 화면 메시지 (240px, 좌측 정렬, swap 없음)
    let msg240_labels: &[(&str, usize, usize)] = &[
        ("어떤 데이터로 플레이하시겠습니까?", 0x3664 + 120, 12), // どのデータで あそびますか？ +1row
        ("이 데이터로 괜찮습니까?",           0x4294, 12), // このデータで よろしいですか？
    ];
    for &(label, abs_offset, height) in msg240_labels {
        let bitmap = sprite::render_text_sprite_aligned(
            font, label, 240, height, 12.0,
            0, 2, 7, sprite::HAlign::Left(0), sprite::VAlign::Center,
        );
        sprite::patch_spr_block(data, abs_offset, &bitmap)
            .with_context(|| format!("SAVE_16 '{}' 패치 실패", label))?;
    }

    Ok(())
}

/// SAVE_256.SPR: 저장 장치 라벨 패치 (8bpp, 144px).
pub fn patch_save256(data: &mut [u8], font: &fontdue::Font) -> Result<()> {
    // 8bpp, 144px, 각 슬롯은 팔레트 오프셋 48씩 차이
    // (bg, outline, fill) per slot
    let slot_palettes: &[(u8, u8, u8)] = &[
        (28, 41, 47),   // Slot 1: 本体 RAM → 본체 RAM
        (76, 89, 95),   // Slot 2: カートリッジ 1 → 카트리지 1
        (124, 137, 143), // Slot 3: カートリッジ 2 → 카트리지 2
        (172, 185, 191), // Slot 4: カートリッジ 3 → 카트리지 3
    ];
    // (label, start_row, height, font_size)
    let slot_entries: &[(&str, usize, usize, f32)] = &[
        ("본체 RAM",  13, 11, 8.0),
        ("카트리지 1", 61, 10, 8.0),
        ("카트리지 2", 110, 9, 8.0),
        ("카트리지 3", 158, 9, 8.0),
    ];
    let bpr_256 = 144; // 8bpp

    for (i, &(label, start_row, height, font_size)) in
        slot_entries.iter().enumerate()
    {
        let (bg, outline, fill) = slot_palettes[i];
        let bitmap = sprite::render_text_sprite_8bpp(
            font, label, 144, height, font_size, bg, outline, fill, 0,
        );
        let offset = start_row * bpr_256;
        sprite::patch_spr_block(data, offset, &bitmap)
            .with_context(|| format!("SAVE_256 '{}' 패치 실패", label))?;
    }

    Ok(())
}

/// MENU1S.SPR: 메뉴 라벨 + 캐릭터 이름 패치.
pub fn patch_menu1s(
    data: &mut [u8],
    font_64: &fontdue::Font,
    font_56: &fontdue::Font,
) -> Result<()> {
    // 64px 메뉴 라벨 (15행 블록 × 5, JP 배경 보존)
    // 5블록 배경 OR 합성 → 텍스트 없는 깨끗한 배경 생성
    let menu_labels: &[(&str, usize)] = &[
        ("상 태", 0x0000),
        ("특 기", 0x0200),
        ("도 구", 0x0400),
        ("지 면", 0x0600),
        ("설 정", 0x0800),
    ];
    let menu_bpr = 32;
    let menu_block_size = 15 * menu_bpr;
    let offsets: Vec<usize> = menu_labels.iter().map(|&(_, o)| o).collect();

    // 각 바이트 위치에서 5블록의 니블 OR (최대값) → 깨끗한 배경
    let mut bg_template = vec![0u8; menu_block_size];
    for i in 0..menu_block_size {
        let mut max_hi = 0u8;
        let mut max_lo = 0u8;
        for &off in &offsets {
            let b = data[off + i];
            max_hi = max_hi.max((b >> 4) & 0xF);
            max_lo = max_lo.max(b & 0xF);
        }
        bg_template[i] = (max_hi << 4) | max_lo;
    }

    // 5블록 모두 배경 템플릿으로 교체 후 KR 텍스트 합성
    for &(label, offset) in menu_labels {
        data[offset..offset + menu_block_size]
            .copy_from_slice(&bg_template);
        // KR 텍스트: AA 렌더링 (coverage→palette 직접 매핑)
        let bitmap = sprite::render_text_sprite_crisp(
            font_64, label, 64, 15, 10.0,
            0, 0, 2, 2, 60, // ss_madou 방식: threshold=60, outline 없음
        );
        // 니블 단위 합성: 비배경(≠0) 니블만 덮어쓰기.
        // 바이트 단위로 하면 한 니블이 0(투명)일 때 bg_template을 덮어씀.
        for i in 0..bitmap.len().min(menu_block_size) {
            let txt_hi = (bitmap[i] >> 4) & 0xF;
            let txt_lo = bitmap[i] & 0xF;
            let bg = data[offset + i];
            let out_hi = if txt_hi != 0 { txt_hi } else { (bg >> 4) & 0xF };
            let out_lo = if txt_lo != 0 { txt_lo } else { bg & 0xF };
            data[offset + i] = (out_hi << 4) | out_lo;
        }
    }

    // 56px 캐릭터 이름 (3블록, base=0x1BB8, stride=16행, h=14행)
    {
        let name_bpr = 28; // 56px / 2
        let name_h = 14;
        let name_stride = 16 * name_bpr; // 448
        let name_base = 0x1BB8;
        let name_block_size = name_h * name_bpr;

        // 3블록 OR 배경 + 글자 잔해 클리어 (밝은 값으로 채우기)
        let mut name_bg = vec![0u8; name_block_size];
        let name_offsets = [name_base, name_base + name_stride, name_base + 2 * name_stride];
        for i in 0..name_block_size {
            let mut max_hi = 0u8;
            let mut max_lo = 0u8;
            for &off in &name_offsets {
                if off + i < data.len() {
                    let b = data[off + i];
                    max_hi = max_hi.max((b >> 4) & 0xF);
                    max_lo = max_lo.max(b & 0xF);
                }
            }
            name_bg[i] = (max_hi << 4) | max_lo;
        }

        let char_names: &[(&str, usize)] = &[
            ("아르르 나쟈",   name_offsets[0]),
            ("루루",         name_offsets[1]),
            ("셰죠 위그이",   name_offsets[2]),
        ];
        for &(label, offset) in char_names {
            // 배경 템플릿 복사
            data[offset..offset + name_block_size]
                .copy_from_slice(&name_bg);
            // AA 텍스트 합성
            let bitmap = sprite::render_text_sprite_crisp(
                font_56, label, 56, name_h, 10.0,
                0, 0, 2, 2, 60, // ss_madou 방식: threshold=60, outline 없음
            );
            for i in 0..bitmap.len().min(name_block_size) {
                let txt_hi = (bitmap[i] >> 4) & 0xF;
                let txt_lo = bitmap[i] & 0xF;
                let bg = data[offset + i];
                let out_hi = if txt_hi != 0 { txt_hi } else { (bg >> 4) & 0xF };
                let out_lo = if txt_lo != 0 { txt_lo } else { bg & 0xF };
                data[offset + i] = (out_hi << 4) | out_lo;
            }
        }
    }

    Ok(())
}

/// RANK16.SPR: 랭킹 화면 패치 (캐릭터 이름 + 순위 라벨 + 스코어 타이틀).
pub fn patch_rank16(
    data: &mut [u8],
    rank96_font: &fontdue::Font,
    rank64_font: &fontdue::Font,
    rank48_font: &fontdue::Font,
    rank32_font: &fontdue::Font,
) -> Result<()> {
    // --- 64px 캐릭터 이름 (13개, 4bpp) ---
    let name_entries: &[(&str, usize, usize)] = &[
        ("아르르",     0x6180, 10),
        ("루루",       0x6380, 10),
        ("셰죠",       0x6580, 11),
        ("세리리",     0x6780, 11),
        ("드라코",     0x6980, 11),
        ("하피",       0x6B80, 12),
        ("위치",       0x6D80, 11),
        ("인큐버스",   0x6F80, 11),
        ("전갈맨",     0x7180, 11),
        ("스켈레톤T",  0x7380, 11),
        ("B.키키모라", 0x7580, 11),
        ("아울베어",   0x7780, 11),
        ("꼴찌",       0x7980, 11),
    ];
    let name_bpr = 32; // 64px / 2
    // 64px 이름 영역 전체 클리어 (0x6100-0x7B00)
    data[0x6100..0x7B00].fill(0);
    for &(label, offset, height) in name_entries {
        let bitmap = sprite::render_text_sprite(
            rank64_font, label, 64, height, 10.0,
            0, 1, 15,
        );
        sprite::patch_spr_block(data, offset + name_bpr, &bitmap)
            .with_context(|| format!("RANK16 이름 '{}' 패치 실패", label))?;
    }

    // --- 48px ビリっけつ 라벨 (11행) ---
    {
        let bitmap = sprite::render_text_sprite(
            rank48_font, "꼴찌", 48, 11, 9.0,
            0, 1, 15,
        );
        sprite::patch_spr_block(data, 0x5A80, &bitmap)
            .with_context(|| "RANK16 꼴찌(48px) 패치 실패")?;
    }

    // --- 32px 순위 라벨 (1위~9위) ---
    // 1位: rows 8-23 (16행), 2位: rows 25-35 (11행) — 동일 블록 내
    // 3位~9位: 각 12행 블록
    let rank_labels: &[(&str, usize, usize, f32)] = &[
        ("1 위", 0x5080, 16, 14.0), // rows 8-23 (자간 추가)
        ("2위",  0x5190, 11, 10.0), // rows 25-35
        ("3위",  0x5280, 12, 10.0),
        ("4위",  0x5380, 12, 10.0),
        ("5위",  0x5480, 12, 10.0),
        ("6위",  0x5580, 12, 10.0),
        ("7위",  0x5680, 12, 10.0),
        ("8위",  0x5780, 12, 10.0),
        ("9위",  0x5880, 12, 10.0),
    ];
    let rank_bpr = 16; // 32px / 2
    for &(label, offset, height, font_size) in rank_labels {
        let mut bitmap = sprite::render_text_sprite(
            rank32_font, label, 32, height, font_size,
            0, 3, 6,
        );
        // 우측 시프트 (1위=2px, 나머지=6px)
        let shift_px = if height > 12 { 2 } else { 6 };
        let shift_bytes = shift_px / 2;
        for row in 0..height {
            let s = row * rank_bpr;
            bitmap[s..s + rank_bpr].rotate_right(shift_bytes);
            bitmap[s..s + shift_bytes].fill(0);
        }
        sprite::patch_spr_block(data, offset, &bitmap)
            .with_context(|| format!("RANK16 순위 '{}' 패치 실패", label))?;
    }

    // --- 96px 스코어 타이틀 (7블록) ---
    let score_bpr = 48; // 96px / 2

    // 2줄 타이틀 (블록 전체 클리어 후 렌더링)
    let score_block_size = 48 * score_bpr; // 48행 × 48 bpr
    let score_2line: &[(&str, &str, usize)] = &[
        ("뿌요뿌요", "던전",       0x0000),
        ("파이어",   "마운틴",     0x0900),
        ("스타라이트", "스테이지", 0x1200),
        ("워터",     "파라다이스", 0x1B00),
        ("원더",     "정글",       0x2D00),
        ("얼티밋",   "타워",       0x3600),
    ];
    for &(line1, line2, block_offset) in score_2line {
        data[block_offset..block_offset + score_block_size].fill(0);

        // AA + X-gradient: 어두운→밝은 (max 5→15 / 3→15), 17pt
        let bmp1 = sprite::render_text_sprite_aa_gradient(
            rank96_font, line1, 96, 22, 17.0,
            0, 2, 5, 15, 0.45, 15, &[4, 7], 2, GradientAxis::X,
        );
        sprite::patch_spr_block(data, block_offset + 3 * score_bpr, &bmp1)
            .with_context(|| format!("RANK16 타이틀 '{}' L1 패치 실패", line1))?;

        let bmp2 = sprite::render_text_sprite_aa_gradient(
            rank96_font, line2, 96, 22, 17.0,
            0, 2, 3, 15, 0.45, 15, &[4, 7], 2, GradientAxis::X,
        );
        sprite::patch_spr_block(data, block_offset + 24 * score_bpr, &bmp2)
            .with_context(|| format!("RANK16 타이틀 '{}' L2 패치 실패", line2))?;
    }

    // 1줄 타이틀 (AA + X-gradient, 어두운→밝은, 17pt)
    {
        let block_offset = 0x2400;
        data[block_offset..block_offset + score_block_size].fill(0);
        let bmp = sprite::render_text_sprite_aa_gradient(
            rank96_font, "호러 하우스", 96, 24, 17.0,
            0, 2, 3, 15, 0.45, 15, &[4, 7], 2, GradientAxis::X,
        );
        sprite::patch_spr_block(data, block_offset + 12 * score_bpr, &bmp)
            .with_context(|| "RANK16 타이틀 '호러 하우스' 패치 실패")?;
    }

    Ok(())
}

/// STAGE.SPR: 스테이지 선택 라벨 패치.
pub fn patch_stage(data: &mut [u8], font: &fontdue::Font) -> Result<()> {
    // RANK16 스코어 타이틀과 동일 포맷: 4bpp, w=96, bpr=48, 48행/블록
    // 7블록 × 48행 × 48bpr = 7 × 0x900 = 16128 bytes (나머지 = 숫자)
    let stage_w = 96usize;
    let stage_bpr = 48usize; // 4bpp: 96px / 2
    let stage_block_size = 48 * stage_bpr; // 0x900

    // 2줄 스테이지명 (7블록)
    let stage_2line: &[(&str, &str, usize)] = &[
        ("뿌요뿌요", "던전",       0),
        ("파이어",   "마운틴",     1),
        ("스타라이트", "스테이지", 2),
        ("워터",     "파라다이스", 3),
        ("호러",     "하우스",     4),
        ("원더",     "정글",       5),
        ("얼티밋",   "타워",       6),
    ];

    for &(line1, line2, block_idx) in stage_2line {
        let block_offset = block_idx * stage_block_size;
        data[block_offset..block_offset + stage_block_size].fill(0);

        // AA + X-gradient: 어두운→밝은 (RANK16과 동일, 17pt)
        let bmp1 = sprite::render_text_sprite_aa_gradient(
            font, line1, stage_w, 22, 17.0,
            0, 2, 5, 15, 0.45, 15, &[4, 7], 2, GradientAxis::X,
        );
        sprite::patch_spr_block(data, block_offset + 3 * stage_bpr, &bmp1)
            .with_context(|| format!("STAGE '{}' L1 패치 실패", line1))?;

        let bmp2 = sprite::render_text_sprite_aa_gradient(
            font, line2, stage_w, 22, 17.0,
            0, 2, 3, 15, 0.45, 15, &[4, 7], 2, GradientAxis::X,
        );
        sprite::patch_spr_block(data, block_offset + 24 * stage_bpr, &bmp2)
            .with_context(|| format!("STAGE '{}' L2 패치 실패", line2))?;
    }

    Ok(())
}

/// WORLDS2.SPR: 월드맵 라벨 패치 (8bpp, 144px, 배경 데이터 사용).
pub fn patch_worlds2(data: &mut [u8], font: &fontdue::Font, bg_path: &Path) -> Result<()> {
    // per-block MODE 배경 로드 (header: 9 × (row_start u16, row_count u16) + data)
    let bg_data = std::fs::read(bg_path)
        .with_context(|| format!("WORLDS2 배경 데이터 읽기 실패: {}", bg_path.display()))?;

    let worlds2_w = 144usize;
    let worlds2_bpr = 144usize; // 8bpp

    // 헤더 파싱: 9 블록 × 4 bytes (row_start u16 LE, row_count u16 LE)
    let num_blocks = 9usize;
    let header_size = num_blocks * 4;
    anyhow::ensure!(bg_data.len() >= header_size, "WORLDS2 배경 헤더 부족");

    let worlds2_labels: &[&str] = &[
        "뿌요뿌요 던전", "워터 파라다이스", "파이어 마운틴",
        "스타라이트 스테이지", "원더 정글", "호러 하우스",
        "얼티밋 타워", "상점", "안내소",
    ];

    let mut bg_offset = header_size;
    for bi in 0..num_blocks {
        let row_start = u16::from_le_bytes([bg_data[bi*4], bg_data[bi*4+1]]) as usize;
        let row_count = u16::from_le_bytes([bg_data[bi*4+2], bg_data[bi*4+3]]) as usize;
        let bg_size = row_count * worlds2_w;
        let label = worlds2_labels[bi];

        // 1. per-block 배경 적용
        for row in 0..row_count {
            let dst = (row_start + row) * worlds2_bpr;
            let src = bg_offset + row * worlds2_w;
            data[dst..dst + worlds2_w]
                .copy_from_slice(&bg_data[src..src + worlds2_w]);
        }
        bg_offset += bg_size;

        // 2. EN 스타일 텍스트 렌더링 (fill=187, outline=132)
        // x=19 좌측 정렬: 중앙 렌더링 후 좌측 가장자리를 x=19에 배치
        let text_h = 14usize;
        let text_bmp = sprite::render_text_sprite_8bpp(
            font, label, worlds2_w, text_h, 13.0,
            0, 132, 187, 2, // bg=0(투명), outline=0x84, fill=0xBB, tracking=2
        );

        // 렌더링된 비트맵에서 좌측 가장자리 찾기
        let mut left_edge = worlds2_w;
        for row in 0..text_h {
            for x in 0..worlds2_w {
                if text_bmp[row * worlds2_w + x] != 0 && x < left_edge {
                    left_edge = x;
                }
            }
        }
        let shift_x = 19i32 - left_edge as i32; // 좌측 정렬 시프트

        // 3. 텍스트를 블록에 합성 (수직 중앙, x=19 좌측 정렬)
        let text_row_off = (row_count.saturating_sub(text_h) / 2).saturating_sub(2); // 1행 위로
        for row in 0..text_h {
            let dst_row = row_start + text_row_off + row;
            if dst_row >= row_start + row_count { break; }
            for x in 0..worlds2_w {
                let src_x = x as i32 - shift_x;
                if src_x >= 0 && (src_x as usize) < worlds2_w {
                    let text_val = text_bmp[row * worlds2_w + src_x as usize];
                    if text_val != 0 {
                        data[dst_row * worlds2_bpr + x] = text_val;
                    }
                }
            }
        }
    }

    Ok(())
}

/// CSMES.SPR: 중단 데이터 확인 UI 패치 (3섹션).
pub fn patch_csmes(data: &mut [u8], font: &fontdue::Font) -> Result<()> {
    // 섹션 경계: header(0x58) + s1(w=232) + s2(w=40) + s3(w=248)
    let s1_start = 0x0058usize;
    let s2_start = 0x2F78usize;
    let s3_start = 0x34A0usize;

    // --- 섹션 1 (w=232, bpr=116): 메뉴 선택지 2줄 ---
    {
        let s1_bpr = 116usize;
        // 텍스트 블록 A (row 42-73, 32행): 두 줄 모두 이 영역에 렌더링
        // JP: line1 "中断データではじめる" (row 43-55)
        //     line2 "アトラクションに入るまえからやりなおす" (row 59-71)
        let text_row = 42usize;
        let text_h = 32usize;
        let offset = s1_start + text_row * s1_bpr;
        let block_size = text_h * s1_bpr;
        // 영역 클리어 (배경 0x00)
        for i in 0..block_size {
            if offset + i < data.len() {
                data[offset + i] = 0x00;
            }
        }
        // 2줄 렌더링: 상단 line1 (13행), 3행 갭, 하단 line2 (13행)
        // JP 원본: AA 그라데이션 pal 1-A (bg=0)
        let line1 = sprite::render_text_sprite_aa(
            font, "중단 데이터에서 시작", 232, 13, 12.0,
            0, 1, 0xA, 0.5,
        );
        let line1_offset = offset + s1_bpr; // row 43
        for i in 0..line1.len().min(13 * s1_bpr) {
            if line1[i] != 0 && line1_offset + i < data.len() {
                data[line1_offset + i] = line1[i];
            }
        }
        let line2 = sprite::render_text_sprite_aa(
            font, "어트랙션 시작 전부터 다시", 232, 13, 12.0,
            0, 1, 0xA, 0.5,
        );
        let line2_offset = offset + 17 * s1_bpr; // row 59
        for i in 0..line2.len().min(13 * s1_bpr) {
            if line2[i] != 0 && line2_offset + i < data.len() {
                data[line2_offset + i] = line2[i];
            }
        }
    }

    // --- 섹션 2 (w=40, bpr=20): はい/いいえ → 예/아니오 ---
    {
        let s2_bpr = 20usize;
        let s2_buttons: &[(&str, usize, usize)] = &[
            ("예", 19, 13),
            ("아니오", 35, 13),
        ];

        for &(label, row, h) in s2_buttons {
            let offset = s2_start + row * s2_bpr;
            let block_size = h * s2_bpr;
            // 영역 클리어 (배경 0x00)
            for i in 0..block_size {
                if offset + i < data.len() {
                    data[offset + i] = 0x00;
                }
            }
            let bitmap = sprite::render_text_sprite(
                font, label, 40, h, 10.0,
                0, // bg
                3, // outline
                6, // fill
            );
            for i in 0..bitmap.len().min(block_size) {
                if bitmap[i] != 0 && offset + i < data.len() {
                    data[offset + i] = bitmap[i];
                }
            }
        }
    }

    // --- 섹션 3 (w=248, bpr=124): 경고문 + 캐릭터별 확인 ---
    {
        let s3_bpr = 124usize;
        let s3_blocks: &[(&str, usize, usize)] = &[
            // (text, row, height) — 6블록, 간격 16행
            ("계속하시겠습니까? 중단 데이터가 삭제됩니다", 0, 13),
            ("계속하시겠습니까?", 16, 13),
            ("이대로 시작하면 아르르의 중단 데이터가", 32, 13),
            ("삭제됩니다. 계속하시겠습니까?", 48, 13),
            ("이대로 시작하면 루루의 중단 데이터가", 64, 13),
            ("삭제됩니다. 계속하시겠습니까?", 80, 13),
        ];

        for &(label, row, h) in s3_blocks {
            let offset = s3_start + row * s3_bpr;
            let block_size = h * s3_bpr;
            // 영역 클리어 (배경 0x00)
            for i in 0..block_size {
                if offset + i < data.len() {
                    data[offset + i] = 0x00;
                }
            }
            let bitmap = sprite::render_text_sprite(
                font, label, 248, h, 10.0,
                0, // bg
                3, // outline
                6, // fill
            );
            for i in 0..bitmap.len().min(block_size) {
                if bitmap[i] != 0 && offset + i < data.len() {
                    data[offset + i] = bitmap[i];
                }
            }
        }
    }

    Ok(())
}

/// FONT16S.SPR: 상태이상/전투 텍스트 한글 패치 (29개 세그먼트).
///
/// 4bpp 스프라이트, h=8. 세그먼트별 팔레트가 다름 (bg=0, outline=1, fill=7/9/10/11/12).
pub fn patch_font16s(data: &mut [u8], font: &fontdue::Font) -> Result<()> {
    // (start, end, width, height, text, bg, outline, fill)
    #[allow(clippy::type_complexity)]
    let segments: &[(usize, usize, usize, usize, &str, u8, u8, u8)] = &[
        (0x0F00, 0x0F60, 24, 8, "빗나감!",    0, 1, 9),
        (0x0F60, 0x0FE0, 32, 8, "혼란",       0, 1, 7),
        (0x0FE0, 0x1040, 24, 8, "실명",       0, 1, 7),
        (0x1040, 0x10C0, 32, 8, "복통",       0, 1, 7),
        (0x10C0, 0x1140, 32, 8, "다이어트",   0, 1, 7),
        (0x1140, 0x11C0, 32, 8, "공복",       0, 1, 7),
        (0x11C0, 0x1240, 32, 8, "봉인",       0, 1, 7),
        (0x1240, 0x12C0, 32, 8, "환각",       0, 1, 7),
        (0x12C0, 0x1320, 24, 8, "수면",       0, 1, 7),
        (0x1320, 0x13A0, 32, 8, "매혹",       0, 1, 7),
        (0x13A0, 0x1420, 32, 8, "감동",       0, 1, 7),
        (0x1420, 0x1460, 16, 8, "마비",       0, 1, 11),
        (0x1460, 0x14E0, 32, 8, "정지!",      0, 1, 10),
        (0x14E0, 0x1540, 24, 8, "대기",       0, 1, 7),
        (0x1580, 0x1600, 32, 8, "방어막",     0, 1, 7),
        (0x1600, 0x1660, 24, 8, "무적",       0, 1, 9),
        (0x1660, 0x16A0, 16, 8, "중독",       0, 1, 11),
        (0x16A0, 0x1720, 32, 8, "공격",       0, 1, 7),
        (0x1720, 0x17A0, 32, 8, "방어",       0, 1, 7),
        (0x1840, 0x18A0, 24, 8, "파워",       0, 1, 7),
        (0x18A0, 0x1900, 24, 8, "쉴드",       0, 1, 7),
        (0x1900, 0x1960, 24, 8, "스피드",     0, 1, 7),
        (0x1960, 0x19C0, 24, 8, "부유",       0, 1, 7),
        (0x19C0, 0x1A80, 48, 8, "리바이브",   0, 1, 7),
        (0x1A80, 0x1B20, 40, 8, "크리티컬!",  0, 1, 9),
        (0x1BE0, 0x1CA0, 48, 8, "레벨업!",    0, 1, 12),
        (0x1D60, 0x1DC0, 24, 8, "업!",        0, 1, 7),
        (0x1DC0, 0x1E20, 24, 8, "다운!",      0, 1, 7),
        (0x1E20, 0x1EA0, 32, 8, "벽파괴",     0, 1, 7),
    ];

    let font_size = 8.0;

    for &(start, end, w, h, text, bg, outline, fill) in segments {
        let size = end - start;
        // 영역 클리어
        data[start..end].fill(0x00);
        // 한글 텍스트 렌더링
        let bitmap = sprite::render_text_sprite(font, text, w, h, font_size, bg, outline, fill);
        let copy_len = bitmap.len().min(size);
        data[start..start + copy_len].copy_from_slice(&bitmap[..copy_len]);
    }

    Ok(())
}

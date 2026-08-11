//! MES 텍스트 인코딩 및 패치.
//!
//! 번역 JSON의 `ko` 필드를 파싱하여 MES 바이너리로 인코딩하고,
//! 포인터 테이블을 재계산하여 패치된 MES 데이터를 생성.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use anyhow::{bail, ensure, Context, Result};

use crate::text::glyph::GlyphTable;
use crate::text::mes::parse_pointer_table;

/// 텍스트 토큰 (파싱 결과)
#[derive(Debug, Clone, PartialEq)]
pub enum TextToken {
    /// 일반 텍스트 (유니코드 문자열)
    Text(String),
    /// 제어 코드 (0xFFxx, 파라미터 포함)
    Ctrl(Vec<u16>),
    /// 직접 타일 코드
    Tile(u16),
    /// 줄바꿈 (FF02)
    Newline,
}

/// `ko` 필드 텍스트를 토큰 목록으로 파싱
///
/// 지원 마크업:
/// - `{ctrl:FF05:0770}` → Ctrl([0xFF05, 0x0770])
/// - `{tile:0080}` → Tile(0x0080)
/// - `\n` → Newline
/// - ASCII `...` → 단일 전각 말줄임표 `…`
/// - 나머지 → Text
pub fn parse_ko_tokens(text: &str) -> Result<Vec<TextToken>> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    let mut text_buf = String::new();

    fn flush_text(tokens: &mut Vec<TextToken>, text_buf: &mut String) {
        if text_buf.is_empty() {
            return;
        }
        let text = std::mem::take(text_buf).replace("...", "…");
        tokens.push(TextToken::Text(text));
    }

    while let Some(&ch) = chars.peek() {
        if ch == '{' {
            // 텍스트 버퍼 플러시
            flush_text(&mut tokens, &mut text_buf);

            // 중괄호 내용 수집
            chars.next(); // '{'
            let mut inner = String::new();
            let mut found_close = false;
            for ch in chars.by_ref() {
                if ch == '}' {
                    found_close = true;
                    break;
                }
                inner.push(ch);
            }
            if !found_close {
                bail!("닫히지 않은 중괄호: {{{}", inner);
            }

            if let Some(ctrl_rest) = inner.strip_prefix("ctrl:") {
                let parts: Vec<&str> = ctrl_rest.split(':').collect();
                let mut words = Vec::new();
                for part in parts {
                    if part.len() > 4 {
                        // 4자리 초과 → 32비트 값을 u16 쌍으로 분할 (FF01/FF08 주소 등)
                        let val = u32::from_str_radix(part, 16)
                            .with_context(|| format!("잘못된 제어 코드 값: {}", part))?;
                        words.push((val >> 16) as u16);
                        words.push((val & 0xFFFF) as u16);
                    } else {
                        let val = u16::from_str_radix(part, 16)
                            .with_context(|| format!("잘못된 제어 코드 값: {}", part))?;
                        words.push(val);
                    }
                }
                tokens.push(TextToken::Ctrl(words));
            } else if let Some(tile_rest) = inner.strip_prefix("tile:") {
                let val = u16::from_str_radix(tile_rest, 16)
                    .with_context(|| format!("잘못된 타일 코드: {}", tile_rest))?;
                tokens.push(TextToken::Tile(val));
            } else {
                bail!("알 수 없는 마크업: {{{}}}", inner);
            }
        } else if ch == '\n' {
            chars.next();
            flush_text(&mut tokens, &mut text_buf);
            tokens.push(TextToken::Newline);
        } else if ch == '\\' {
            chars.next(); // '\\'
            if chars.peek() == Some(&'n') {
                chars.next(); // 'n'
                flush_text(&mut tokens, &mut text_buf);
                tokens.push(TextToken::Newline);
            } else {
                text_buf.push('\\');
            }
        } else {
            chars.next();
            text_buf.push(ch);
        }
    }

    flush_text(&mut tokens, &mut text_buf);

    Ok(tokens)
}

/// 토큰 목록 → MES 바이너리 인코딩
///
/// 각 토큰을 2바이트 big-endian 워드로 변환:
/// - Text: 각 문자를 GlyphTable로 인코딩
/// - Ctrl: 코드 + 파라미터 워드들
/// - Tile: 직접 타일 코드
/// - Newline: 0xFF02
pub fn encode_tokens(tokens: &[TextToken], table: &GlyphTable) -> Result<Vec<u8>> {
    let mut buf = Vec::new();

    for token in tokens {
        match token {
            TextToken::Text(s) => {
                for ch in s.chars() {
                    let tile_code = table
                        .encode_char(ch)
                        .with_context(|| format!("글리프 테이블에 없는 문자: '{}'", ch))?;
                    buf.extend_from_slice(&tile_code.to_be_bytes());
                }
            }
            TextToken::Ctrl(words) => {
                for &w in words {
                    buf.extend_from_slice(&w.to_be_bytes());
                }
            }
            TextToken::Tile(code) => {
                buf.extend_from_slice(&code.to_be_bytes());
            }
            TextToken::Newline => {
                buf.extend_from_slice(&0xFF02u16.to_be_bytes());
            }
        }
    }

    Ok(buf)
}

/// 번역 엔트리 하나의 패치 정보
#[derive(Clone)]
pub struct PatchEntry {
    /// MES 파일 내 원본 시작 오프셋
    pub offset: usize,
    /// 원본 바이트 길이
    pub orig_len: usize,
    /// 한국어 번역 토큰
    pub tokens: Vec<TextToken>,
    /// 엔트리 ID (디버깅용)
    pub entry_id: String,
    /// raw_hex 직접 치환: (JP글자, KR글자) 쌍.
    /// Some이면 encode_tokens 대신 raw_hex 바이트에서 JP 타일코드를 KR로 1:1 교체.
    pub replacements: Option<Vec<(String, String)>>,
    /// true이면 FF00 직후 종료 (공백 패딩 없음).
    /// 게임 엔진이 다른 문자열과 연결 렌더링하는 엔트리에 사용.
    pub no_pad: bool,
    /// 고정 슬롯을 초과해도 의미를 줄이지 않고 전체 번역 저장을 우선한다.
    /// MENU의 검증된 direct relocation 또는 FF01 continuation에서 소비한다.
    pub preserve_full: bool,
}

/// MES 파일에 번역 패치 적용
///
/// 1. 각 엔트리의 ko 텍스트를 바이너리로 인코딩
/// 2. 역순으로 splice하여 오프셋 보존
/// 3. 포인터 테이블 재계산
pub fn apply_mes_patches(
    mes_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
) -> Result<Vec<u8>> {
    // 원본 포인터 테이블 파싱
    let (orig_ptrs, base) = parse_pointer_table(mes_data);
    ensure!(
        !orig_ptrs.is_empty(),
        "MES 파일에 유효한 포인터 테이블이 없음"
    );
    // 인코딩 + 패치 정보 수집
    let mut patch_infos: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    for patch in patches {
        let encoded = encode_tokens(&patch.tokens, table)
            .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;
        patch_infos.push((patch.offset, patch.orig_len, encoded));
    }

    // 오프셋 기준 정렬 (역순 splice를 위해)
    patch_infos.sort_by_key(|(off, _, _)| *off);

    // orig_len 클램프 (덤프 시 파일 크기와 실제 디컴프레스 크기 차이 보정)
    let buf_len = mes_data.len();
    for (off, orig_len, _) in patch_infos.iter_mut() {
        if *off + *orig_len > buf_len {
            *orig_len = buf_len.saturating_sub(*off);
        }
    }

    // ShiftTable 구축: 각 패치 후 누적 바이트 변화
    let mut shifts: Vec<(usize, isize)> = Vec::new();
    let mut cumulative: isize = 0;
    for &(off, orig_len, ref new_bytes) in &patch_infos {
        let delta = new_bytes.len() as isize - orig_len as isize;
        cumulative += delta;
        shifts.push((off + orig_len, cumulative));
    }

    // 역순으로 splice
    let mut result = mes_data.to_vec();
    for &(off, orig_len, ref new_bytes) in patch_infos.iter().rev() {
        let clamped_len = orig_len.min(result.len().saturating_sub(off));
        let end = off + clamped_len;
        result.splice(off..end, new_bytes.iter().copied());
    }

    // 포인터 테이블 재계산
    // 각 원본 포인터가 가리키는 파일 내 오프셋에 대해 누적 시프트 적용
    let mut new_ptrs = Vec::with_capacity(orig_ptrs.len());
    for &ptr in &orig_ptrs {
        let file_offset = (ptr - base) as usize;
        let shift = shift_at(&shifts, file_offset);
        let new_file_offset = (file_offset as isize + shift) as u32;
        new_ptrs.push(base + new_file_offset);
    }

    // 포인터 테이블 쓰기 (파일 시작 부분)
    for (i, &ptr) in new_ptrs.iter().enumerate() {
        let off = i * 4;
        if off + 3 < result.len() {
            result[off..off + 4].copy_from_slice(&ptr.to_be_bytes());
        }
    }

    // 4바이트 정렬
    while !result.len().is_multiple_of(4) {
        result.push(0);
    }

    Ok(result)
}

/// SEQ 파일에 번역 패치 적용 (고정 길이 교체)
///
/// MES와 달리 포인터 테이블이 없으므로 splice/재배치 불가.
/// 각 엔트리를 원본과 동일한 바이트 길이로 교체:
/// - 짧으면 0x0080(공백) 타일로 패딩 후 FF00 종료
/// - 길면 원본 길이에 맞춰 truncate + 경고 (제어코드 경계 보존)
pub fn apply_seq_patches(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
) -> Result<(Vec<u8>, Vec<String>)> {
    let mut result = seq_data.to_vec();
    let mut warnings = Vec::new();

    for patch in patches {
        let orig_len = patch.orig_len;
        let end = patch.offset + orig_len;

        ensure!(
            end <= result.len(),
            "SEQ 패치 범위 초과: {} offset=0x{:X}, len={}, buf_len={}",
            patch.entry_id,
            patch.offset,
            orig_len,
            result.len()
        );

        // raw_replace: raw_hex에서 JP 타일코드를 KR로 1:1 교체
        // 제어코드/괄호/기호는 원본 그대로 유지
        if let Some(replacements) = &patch.replacements {
            let dest = &mut result[patch.offset..end];
            for (jp_ch, kr_ch) in replacements {
                // JP 타일코드: raw_hex(원본 바이트)에서 forward_map으로 역매핑
                // base_table(원본 JP charmap)이 없으므로, table의 forward_map에서
                // jp_ch에 해당하는 타일코드를 직접 찾음 (한글 덮어쓰기 전 원본)
                // → 실제로는 build.rs에서 base_table을 전달해야 하지만,
                //   여기서는 raw_hex 바이트를 직접 스캔하여 매칭
                let kr_tile = table.encode(kr_ch)
                    .with_context(|| format!("{}: KR 글자 '{}' 타일코드 조회 실패", patch.entry_id, kr_ch))?;
                let kr_bytes = kr_tile.to_be_bytes();
                // jp_ch의 타일코드를 raw_hex에서 찾기: 원본 바이트와 비교
                // (PatchEntry 생성 시 raw_hex에서 추출한 jp_tile을 직접 저장하는 게 이상적이나,
                //  현재는 seq_data 원본에서 해당 위치를 읽어 매칭)
                // → replacements에 JP 타일코드를 직접 포함하도록 변경
                // 현재 구현: (jp_tile_hex, kr_char) 형태로 사용
                if let Ok(jp_tile) = u16::from_str_radix(jp_ch, 16) {
                    let jp_bytes = jp_tile.to_be_bytes();
                    let mut i = 0;
                    while i + 1 < dest.len() {
                        if dest[i] == jp_bytes[0] && dest[i + 1] == jp_bytes[1] {
                            let w = u16::from_be_bytes([dest[i], dest[i + 1]]);
                            if w < 0xFF00 {
                                dest[i] = kr_bytes[0];
                                dest[i + 1] = kr_bytes[1];
                            }
                        }
                        i += 2;
                    }
                }
            }
            continue;
        }

        let encoded = encode_tokens(&patch.tokens, table)
            .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;

        if encoded.len() <= orig_len {
            if patch.no_pad {
                // no_pad: FF00 직후 종료, 나머지 원본 바이트 유지.
                // 게임이 FF00에서 읽기를 중단하므로 이후 바이트는 무관.
                result[patch.offset..patch.offset + encoded.len()]
                    .copy_from_slice(&encoded);
            } else {
                // 짧거나 같음: 제어코드 앞에 공백 패딩 후 교체.
                // 마지막 토큰이 Ctrl이면 제어코드 뗐다 → 공백 패딩 → 재추가.
                // (제어코드 뒤에 패딩하면 다음 페이지로 밀려남)
                let trailing_ctrl_len = match patch.tokens.last() {
                    Some(TextToken::Ctrl(words)) => words.len() * 2,
                    _ => 0,
                };
                let mut padded = encoded.clone();
                if trailing_ctrl_len > 0
                    && trailing_ctrl_len <= padded.len()
                    && padded.len() < orig_len
                {
                    let ctrl_bytes: Vec<u8> =
                        padded[padded.len() - trailing_ctrl_len..].to_vec();
                    padded.truncate(padded.len() - trailing_ctrl_len);
                    while padded.len() + trailing_ctrl_len < orig_len {
                        padded.extend_from_slice(&0x0080u16.to_be_bytes());
                    }
                    padded.extend_from_slice(&ctrl_bytes);
                }
                // trailing Ctrl 없는 엔트리 fallback
                while padded.len() + 1 < orig_len {
                    padded.extend_from_slice(&0x0080u16.to_be_bytes());
                }
                padded.truncate(orig_len);
                result[patch.offset..end].copy_from_slice(&padded);
            }
        } else {
            // 길이 초과: 개발 후보의 고정 슬롯 fallback. 번역 전체를 보존한
            // 것으로 세지 않으며, 마지막 제어 토큰 전체는 원래 슬롯 tail에
            // byte-for-byte 보존한다. 페이지 복귀 주소가 있는 FF01/FF08을
            // FF00으로 바꾸거나 파라미터 중간에서 자르면 다음 데이터를 계속
            // 소비하는 제어 흐름 회귀가 된다.
            let truncated = truncate_tokens_preserving_terminal(
                &patch.tokens,
                table,
                orig_len,
                &patch.entry_id,
            )?;
            warnings.push(format!(
                "{}: 번역 {}B > 원본 {}B, 고정 슬롯 fallback {}B (종결 제어 보존, release blocker)",
                patch.entry_id,
                encoded.len(),
                orig_len,
                truncated.len()
            ));
            ensure!(
                truncated.len() == orig_len,
                "{}: 고정 슬롯 fallback 크기 불일치: expected {}, got {}",
                patch.entry_id,
                orig_len,
                truncated.len()
            );
            result[patch.offset..end].copy_from_slice(&truncated);
        }
    }

    Ok((result, warnings))
}

const SEQ_CHOICE_BLOCK_MARKER: u32 = 0x8402_0032;
const SEQ_CHOICE_BLOCK_SIZE: usize = 0xA0;
const SEQ_CHOICE_POINTER_FIELDS: [usize; 6] = [0x04, 0x18, 0x28, 0x6C, 0x70, 0x74];
const SEQ_CHOICE_TEXT_FIELDS: [usize; 2] = [0x18, 0x28];
const SEQ_CHOICE_X_FIELD: usize = 0x58;
const SEQ_CHOICE_WIDTH_FIELDS: [usize; 2] = [0x80, 0x94];
const SEQ_CHOICE_HEIGHT_FIELDS: [usize; 2] = [0x82, 0x96];
/// geometry 필드가 걸쳐 있는 블록 앞부분의 크기.
///
/// 마지막 height 필드 `+0x96`의 끝까지다. relocation 경로에서 이 범위 안에
/// 텍스트 패치가 들어오면 블록 시프트를 단일 값으로 계산할 수 없으므로
/// fail-closed 판정에 쓴다.
const SEQ_CHOICE_GEOMETRY_SPAN: usize = SEQ_CHOICE_HEIGHT_FIELDS[1] + 2;
const SEQ_CHOICE_GLYPH_WIDTH: u16 = 0x10;
const SEQ_CHOICE_TRANSLATED_MIN_MARGIN: u16 = 0x10;
const SEQ_CHOICE_TRANSLATED_PREFERRED_MARGIN: u16 = 0x20;
const SEQ_CHOICE_VISIBLE_RIGHT: u16 = 0x140;

#[derive(Debug, Clone, PartialEq, Eq)]
struct SeqChoiceBlockLayout {
    block_offset: usize,
    text_pointer_fields: [usize; 2],
    text_targets: [usize; 2],
}

/// GA/GR/GS direct-choice appendix 적용 결과.
///
/// 원본 슬롯과 후속 데이터는 움직이지 않는다. 원본 슬롯을 넘는 선택지만 파일 끝에
/// 추가하고, 그 문자열을 유일하게 가리키는 choice field만 새 주소로 바꾼다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqChoiceAppendReport {
    pub original_size: usize,
    pub patched_size: usize,
    pub appended_entries: usize,
    pub appended_bytes: usize,
    pub redirected_pointer_fields: usize,
    pub expanded_choice_blocks: usize,
}

const SEQ_EXPLICIT_TEXT_POINTER_PREFIX: [u8; 12] = [
    0x84, 0x04, 0x00, 0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// SCENE의 명시적 텍스트 포인터 appendix 적용 결과.
///
/// 원본 슬롯을 넘는 엔트리는 파일 끝에 추가하고 `8404 0032` 명령의 유일한
/// 포인터만 새 주소로 바꾼다. 같은 파일의 byte-identical 번역은 한 appendix를 공유한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqExplicitTextAppendReport {
    pub original_size: usize,
    pub patched_size: usize,
    pub appended_entries: usize,
    pub unique_appended_strings: usize,
    pub appended_bytes: usize,
    pub redirected_pointer_fields: usize,
    pub expanded_choice_blocks: usize,
}

/// MENU.SEQ의 유일한 정렬 포인터 기반 appendix 적용 결과.
///
/// 원본 텍스트 주소가 파일 안에서 정확히 한 번, 4바이트 정렬 필드로 나타나는
/// 초과 엔트리만 file-end appendix로 보낸다. 참조가 없거나 둘 이상인 엔트리는
/// 구조를 더 분류할 때까지 종결 제어를 보존하는 고정 슬롯 개발 fallback에 남긴다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqMenuAppendReport {
    pub original_size: usize,
    pub patched_size: usize,
    pub max_patched_size: usize,
    pub appended_entries: usize,
    pub unique_appended_strings: usize,
    pub appended_bytes: usize,
    pub appendix_string_bytes: usize,
    pub arena_eof_bytes: usize,
    pub redirected_pointer_fields: usize,
    pub direct_relocated_entries: usize,
    pub direct_unique_relocations: usize,
    pub direct_relocated_bytes: usize,
    pub required_preserve_full_relocated_entries: usize,
    pub auto_relocated_entries: usize,
    pub ff01_chained_entries: usize,
    pub ff01_unique_continuations: usize,
    pub ff01_continuation_bytes: usize,
    pub external_chained_entries: usize,
    pub external_unique_continuations: usize,
    pub external_continuation_bytes: usize,
    pub reclaimed_source_bytes: usize,
    pub unresolved_without_pointer: usize,
    pub unresolved_multiple_pointers: usize,
    pub unresolved_unaligned_pointer: usize,
    pub unresolved_unsupported_context: usize,
    pub unresolved_append_budget: usize,
    pub unresolved_reclaim_safety: usize,
    pub unresolved_arena_layout: usize,
    pub fixed_slot_ff00: usize,
    pub fixed_slot_ff01: usize,
    pub fixed_slot_ff08: usize,
}

/// MENU root가 `FF01`로 이어 읽는 외부 continuation 저장 계획.
///
/// `target_address`는 CPU가 읽는 하단 VDP2 주소다. 빌드 단계는 `bytes`를
/// `FONT16B.CEL`의 검증된 cold-catalog 여유 슬롯에 기록하고, 공통 FF01
/// handler가 유효한 상단 replica를 선택할 수 있도록 같은 범위를 넘긴다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqMenuExternalContinuation {
    pub target_address: u32,
    pub bytes: Vec<u8>,
}

fn read_seq_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset + 2)?;
    Some(u16::from_be_bytes(bytes.try_into().unwrap()))
}

fn read_seq_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes(bytes.try_into().unwrap()))
}

fn seq_pointer_target(data: &[u8], field_offset: usize, load_base: u32) -> Option<usize> {
    let pointer = read_seq_u32(data, field_offset)?;
    let target = pointer.checked_sub(load_base)? as usize;
    (target < data.len()).then_some(target)
}

fn scan_seq_choice_blocks(
    data: &[u8],
    load_base: u32,
    reject_invalid_markers: bool,
) -> Result<Vec<SeqChoiceBlockLayout>> {
    let mut blocks = Vec::new();
    let mut offset = 0;
    while offset + SEQ_CHOICE_BLOCK_SIZE <= data.len() {
        if read_seq_u32(data, offset) != Some(SEQ_CHOICE_BLOCK_MARKER) {
            offset += 2;
            continue;
        }

        let invalid_pointer = SEQ_CHOICE_POINTER_FIELDS
            .iter()
            .copied()
            .find(|relative| seq_pointer_target(data, offset + relative, load_base).is_none());
        if let Some(relative) = invalid_pointer {
            ensure!(
                !reject_invalid_markers,
                "choice block 0x{offset:X} +0x{relative:X} 포인터가 파일 범위를 벗어남"
            );
            offset += 2;
            continue;
        }
        let text_pointer_fields = [
            offset + SEQ_CHOICE_TEXT_FIELDS[0],
            offset + SEQ_CHOICE_TEXT_FIELDS[1],
        ];
        let text_targets = [
            seq_pointer_target(data, text_pointer_fields[0], load_base).unwrap(),
            seq_pointer_target(data, text_pointer_fields[1], load_base).unwrap(),
        ];
        blocks.push(SeqChoiceBlockLayout {
            block_offset: offset,
            text_pointer_fields,
            text_targets,
        });
        offset += SEQ_CHOICE_BLOCK_SIZE;
    }
    Ok(blocks)
}

fn parse_seq_choice_blocks(data: &[u8], load_base: u32) -> Result<Vec<SeqChoiceBlockLayout>> {
    let blocks = scan_seq_choice_blocks(data, load_base, true)?;
    ensure!(!blocks.is_empty(), "SEQ choice block을 찾지 못함");
    Ok(blocks)
}

fn choice_ui_width_from_tokens(tokens: &[TextToken], entry_id: &str) -> Result<u16> {
    ensure!(
        tokens.last() == Some(&TextToken::Ctrl(vec![0xFF00])),
        "{entry_id}: direct choice 번역이 FF00으로 끝나지 않음"
    );

    let mut cells = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            TextToken::Text(text) => cells += text.chars().count(),
            TextToken::Tile(_) => cells += 1,
            TextToken::Ctrl(words)
                if index + 1 == tokens.len() && words.as_slice() == [0xFF00] => {}
            TextToken::Ctrl(_) => {
                bail!("{entry_id}: direct choice의 가시 폭을 알 수 없는 제어 코드가 있음")
            }
            TextToken::Newline => {
                bail!("{entry_id}: 다중 행 direct choice geometry는 아직 지원하지 않음")
            }
        }
    }
    let width = cells
        .checked_mul(SEQ_CHOICE_GLYPH_WIDTH as usize)
        .context("direct choice 가시 폭 overflow")?;
    u16::try_from(width).context("direct choice 가시 폭이 u16 범위를 벗어남")
}

fn translated_choice_box_width(tokens: &[TextToken], entry_id: &str) -> Result<u16> {
    choice_ui_width_from_tokens(tokens, entry_id)?
        .checked_add(SEQ_CHOICE_TRANSLATED_PREFERRED_MARGIN)
        .context("번역 choice 안전 여백을 더한 폭이 u16 범위를 벗어남")
}

fn choice_ui_width_from_original(data: &[u8], target: usize) -> Result<u16> {
    let mut cells = 0usize;
    let mut offset = target;
    loop {
        let word = read_seq_u16(data, offset)
            .with_context(|| format!("choice text 0x{target:X}가 FF00 전에 파일 끝에 도달"))?;
        offset += 2;
        match word {
            0xFF00 => break,
            0xFF02 => bail!("choice text 0x{target:X}: 다중 행 geometry는 아직 지원하지 않음"),
            0xFF01..=0xFFFF => {
                bail!("choice text 0x{target:X}: 가시 폭을 알 수 없는 제어 코드 0x{word:04X}")
            }
            _ => cells += 1,
        }
    }
    let width = cells
        .checked_mul(SEQ_CHOICE_GLYPH_WIDTH as usize)
        .context("원본 choice 가시 폭 overflow")?;
    u16::try_from(width).context("원본 choice 가시 폭이 u16 범위를 벗어남")
}

fn count_aligned_pointer_occurrences(data: &[u8], pointer: u32) -> Vec<usize> {
    let needle = pointer.to_be_bytes();
    (0..data.len().saturating_sub(3))
        .step_by(2)
        .filter(|&offset| data[offset..offset + 4] == needle)
        .collect()
}

fn count_pointer_occurrences(data: &[u8], pointer: u32) -> Vec<usize> {
    let needle = pointer.to_be_bytes();
    data.windows(needle.len())
        .enumerate()
        .filter_map(|(offset, bytes)| (bytes == needle).then_some(offset))
        .collect()
}

fn menu_pointer_has_supported_context(data: &[u8], field: usize, load_base: u32) -> bool {
    let command_prefix = field.checked_sub(8).and_then(|offset| data.get(offset..offset + 4));
    if matches!(
        command_prefix,
        Some([0x84, 0x0C, 0x00, 0x34] | [0x27, 0x00, 0x02, 0x00])
    ) {
        return true;
    }

    let is_file_pointer = |offset: usize| {
        read_seq_u32(data, offset).is_some_and(|pointer| {
            pointer
                .checked_sub(load_base)
                .is_some_and(|relative| (relative as usize) < data.len())
        })
    };
    [4usize, 8].into_iter().any(|stride| {
        field
            .checked_sub(stride)
            .is_some_and(is_file_pointer)
            && field
                .checked_add(stride)
                .is_some_and(is_file_pointer)
    })
}

fn terminal_control_bytes(tokens: &[TextToken], entry_id: &str) -> Result<Vec<u8>> {
    let words = match tokens.last() {
        Some(TextToken::Ctrl(words)) => words,
        _ => bail!("{entry_id}: MENU appendix 번역이 종료 제어코드로 끝나지 않음"),
    };
    match words.as_slice() {
        [0xFF00] | [0xFF01, _, _] | [0xFF08, _, _] => {}
        _ => bail!(
            "{entry_id}: MENU appendix에서 지원하지 않는 종료 제어코드: {words:04X?}"
        ),
    }
    let mut bytes = Vec::with_capacity(words.len() * 2);
    for word in words {
        bytes.extend_from_slice(&word.to_be_bytes());
    }
    Ok(bytes)
}

fn encode_menu_body_units(
    tokens: &[TextToken],
    table: &GlyphTable,
    entry_id: &str,
) -> Result<Vec<Vec<u8>>> {
    let mut units = Vec::new();
    for token in tokens {
        match token {
            TextToken::Text(text) => {
                for ch in text.chars() {
                    let tile_code = table.encode_char(ch).with_context(|| {
                        format!("{entry_id}: 글리프 테이블에 없는 문자: '{ch}'")
                    })?;
                    units.push(tile_code.to_be_bytes().to_vec());
                }
            }
            TextToken::Ctrl(words) => {
                let mut bytes = Vec::with_capacity(words.len() * 2);
                for word in words {
                    bytes.extend_from_slice(&word.to_be_bytes());
                }
                units.push(bytes);
            }
            TextToken::Tile(code) => units.push(code.to_be_bytes().to_vec()),
            TextToken::Newline => units.push(0xFF02u16.to_be_bytes().to_vec()),
        }
    }
    Ok(units)
}

/// `FF08` 종결 엔트리를 재배치할 때 유지해야 하는 복귀 계약.
///
/// `FF08:addr`는 복귀주소로 토큰 바로 다음 바이트를 push하는 call이다
/// (handler `0x0600BB30`). 공유 블록 `0x00219C00`은 `FF05` 페이지 전환 뒤
/// `FF09`(handler `0x0600BB6C`)로 그 주소를 pop한다. 원본에서 그 자리는 곧
/// 다음 엔트리이므로, `FF08` 종결은 "페이지를 넘기고 **뒤에 물리적으로 오는
/// 바이트**를 다음 페이지로 읽는다"는 뜻이다. `MENU_SEQ_X10`에서 `FF08`로
/// 끝나는 8개 엔트리가 예외 없이 다음 엔트리와 간극 0인 반면 `FF01`/`FF00`
/// 종결은 6~148B 간극이 섞이는 것이 이 인접성의 근거다.
///
/// 따라서 엔트리를 슬롯 밖으로 옮기면 `FF09`의 복귀가 다음 엔트리가 아니라
/// continuation 뒤의 arena 바이트로 떨어진다. 렌더러는 종결을 만나지 못한 채
/// 남의 텍스트나 글리프 데이터를 계속 소비한다.
///
/// 여기서는 인접성에 기대는 대신 continuation 끝에 원본의 **재개 절대주소로
/// 가는 `FF01`**을 명시해 복귀 목적지를 고정한다. 실행 순서는
/// `root FF01 → continuation 본문 → FF08(page) → FF09 → FF01(원본 재개점)`이다.
fn menu_ff08_resume_address(patch: &PatchEntry, load_base: u32) -> Result<u32> {
    let resume_offset = patch
        .offset
        .checked_add(patch.orig_len)
        .context("MENU FF08 원본 재개 오프셋 overflow")?;
    load_base
        .checked_add(
            u32::try_from(resume_offset)
                .context("MENU FF08 원본 재개 오프셋 u32 변환 실패")?,
        )
        .context("MENU FF08 원본 재개 주소 overflow")
}

fn split_menu_overflow_chain(
    patch: &PatchEntry,
    table: &GlyphTable,
    continuation_target: u32,
    load_base: u32,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let terminal_words = match patch.tokens.last() {
        Some(TextToken::Ctrl(words))
            if matches!(
                words.as_slice(),
                [0xFF00] | [0xFF01, _, _] | [0xFF08, _, _]
            ) =>
        {
            words
        }
        _ => bail!(
            "{}: MENU chain 승격은 FF00/FF01/FF08 종결만 지원함",
            patch.entry_id
        ),
    };
    let terminal = terminal_words
        .iter()
        .flat_map(|word| word.to_be_bytes())
        .collect::<Vec<_>>();
    ensure!(
        patch.orig_len >= 6 && patch.orig_len.is_multiple_of(2),
        "{}: MENU chain 원본 슬롯 {}B가 FF01 target을 수용하지 못함",
        patch.entry_id,
        patch.orig_len
    );

    let body_budget = patch.orig_len - 6;
    let units = encode_menu_body_units(
        &patch.tokens[..patch.tokens.len() - 1],
        table,
        &patch.entry_id,
    )?;
    let mut root = Vec::with_capacity(patch.orig_len);
    let mut continuation = Vec::new();
    let mut spilled = false;
    for unit in units {
        if !spilled && root.len() + unit.len() <= body_budget {
            root.extend_from_slice(&unit);
        } else {
            spilled = true;
            continuation.extend_from_slice(&unit);
        }
    }
    ensure!(
        spilled && !continuation.is_empty(),
        "{}: MENU chain 정책 엔트리가 더 이상 슬롯을 초과하지 않음",
        patch.entry_id
    );

    // FF01은 앞쪽 토큰 스트림과 continuation을 잇는 제어 흐름이다. 남는
    // body budget을 먼저 padding하면 마지막 root 토큰과 continuation의
    // 첫 토큰 사이에 가짜 타일이 실행된다. 특히 파라미터를 가진 제어코드
    // 연쇄에서는 메뉴 렌더러가 fatal idle로 들어갈 수 있다. 따라서 root는
    // 마지막으로 온전히 들어간 unit 바로 뒤에 두고, 슬롯 크기 보존용 padding은
    // FF01 뒤의 도달 불가능 영역에만 둔다.
    let root_jump_offset = root.len();
    root.extend_from_slice(&0xFF01u16.to_be_bytes());
    root.extend_from_slice(&((continuation_target >> 16) as u16).to_be_bytes());
    root.extend_from_slice(&(continuation_target as u16).to_be_bytes());
    while root.len() < patch.orig_len {
        root.extend_from_slice(&0x0080u16.to_be_bytes());
    }
    continuation.extend_from_slice(&terminal);
    // FF08 종결의 복귀 목적지를 원본의 토큰 직후 절대주소로 고정한다. 이 6바이트는
    // 재배치가 만든 제어 흐름이지 번역문의 일부가 아니므로 아래 등가성 검사에서
    // 제외한다.
    let return_jump_len = if terminal_words[0] == 0xFF08 {
        let resume_address = menu_ff08_resume_address(patch, load_base)?;
        continuation.extend_from_slice(&0xFF01u16.to_be_bytes());
        continuation.extend_from_slice(&((resume_address >> 16) as u16).to_be_bytes());
        continuation.extend_from_slice(&(resume_address as u16).to_be_bytes());
        6
    } else {
        0
    };

    ensure!(
        root.len() == patch.orig_len,
        "{}: MENU chain root 크기 drift",
        patch.entry_id
    );
    ensure!(
        root[root_jump_offset + 6..]
            .chunks_exact(2)
            .all(|word| word == 0x0080u16.to_be_bytes()),
        "{}: MENU chain root의 FF01 뒤에 padding 외 데이터가 있음",
        patch.entry_id
    );
    let mut reconstructed = root[..root_jump_offset].to_vec();
    reconstructed.extend_from_slice(&continuation[..continuation.len() - return_jump_len]);
    ensure!(
        reconstructed == encode_tokens(&patch.tokens, table)?,
        "{}: MENU chain의 root + continuation이 번역 전체와 일치하지 않음",
        patch.entry_id
    );
    Ok((root, continuation))
}

fn split_menu_ff01_overflow(
    patch: &PatchEntry,
    table: &GlyphTable,
    continuation_target: u32,
    load_base: u32,
) -> Result<(Vec<u8>, Vec<u8>)> {
    ensure!(
        matches!(
            patch.tokens.last(),
            Some(TextToken::Ctrl(words)) if matches!(words.as_slice(), [0xFF01, _, _])
        ),
        "{}: MENU 내부 chain 승격은 FF01 + 32비트 target 종결만 지원함",
        patch.entry_id
    );
    split_menu_overflow_chain(patch, table, continuation_target, load_base)
}

fn plan_menu_continuation_bins_greedy(
    arena: &[Range<usize>],
    continuation_lengths: &[usize],
) -> Option<Vec<usize>> {
    let item_order = {
        let mut order = (0..continuation_lengths.len()).collect::<Vec<_>>();
        order.sort_by_key(|index| (std::cmp::Reverse(continuation_lengths[*index]), *index));
        order
    };
    for best_fit in [true, false] {
        let mut remaining = arena
            .iter()
            .map(|range| range.end - range.start)
            .collect::<Vec<_>>();
        let mut assignments = vec![usize::MAX; continuation_lengths.len()];
        let mut complete = true;
        for &item_index in &item_order {
            let length = continuation_lengths[item_index];
            let candidate = remaining
                .iter()
                .enumerate()
                .filter(|(_, capacity)| **capacity >= length)
                .min_by_key(|(index, capacity)| {
                    if best_fit {
                        (**capacity - length, *index)
                    } else {
                        (usize::MAX - **capacity, *index)
                    }
                })
                .map(|(index, _)| index);
            let Some(bin_index) = candidate else {
                complete = false;
                break;
            };
            remaining[bin_index] -= length;
            assignments[item_index] = bin_index;
        }
        if complete {
            return Some(assignments);
        }
    }
    None
}

fn plan_menu_continuation_bins(
    arena: &[Range<usize>],
    continuation_lengths: &[usize],
) -> Option<Vec<usize>> {
    if let Some(assignments) =
        plan_menu_continuation_bins_greedy(arena, continuation_lengths)
    {
        return Some(assignments);
    }

    fn search(
        item_index: usize,
        lengths: &[usize],
        remaining: &mut [usize],
        assignments: &mut [usize],
        failed: &mut HashSet<(usize, Vec<usize>)>,
    ) -> bool {
        if item_index == lengths.len() {
            return true;
        }
        if lengths[item_index..].iter().sum::<usize>() > remaining.iter().sum::<usize>() {
            return false;
        }

        let mut normalized_remaining = remaining.to_vec();
        normalized_remaining.sort_unstable();
        let state = (item_index, normalized_remaining);
        if failed.contains(&state) {
            return false;
        }

        let length = lengths[item_index];
        let mut candidates = remaining
            .iter()
            .enumerate()
            .filter(|(_, capacity)| **capacity >= length)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        candidates.sort_by_key(|index| (remaining[*index] - length, *index));

        let mut tried_capacities = HashSet::new();
        for bin_index in candidates {
            if !tried_capacities.insert(remaining[bin_index]) {
                continue;
            }
            remaining[bin_index] -= length;
            assignments[item_index] = bin_index;
            if search(
                item_index + 1,
                lengths,
                remaining,
                assignments,
                failed,
            ) {
                return true;
            }
            remaining[bin_index] += length;
        }

        failed.insert(state);
        false
    }

    let mut remaining = arena
        .iter()
        .map(|range| range.end - range.start)
        .collect::<Vec<_>>();
    if continuation_lengths.iter().sum::<usize>() > remaining.iter().sum::<usize>()
        || continuation_lengths.iter().copied().max().unwrap_or(0)
            > remaining.iter().copied().max().unwrap_or(0)
    {
        return None;
    }
    let mut assignments = vec![usize::MAX; continuation_lengths.len()];
    let mut failed = HashSet::new();
    search(
        0,
        continuation_lengths,
        &mut remaining,
        &mut assignments,
        &mut failed,
    )
    .then_some(assignments)
}

fn collect_menu_reclaimed_ranges(
    patches: &[PatchEntry],
    sources: &[(usize, usize, usize, &str)],
    load_base: u32,
    pointer_occurrences: &HashMap<u32, Vec<usize>>,
) -> Result<Vec<Range<usize>>> {
    let mut reclaimed_ranges = Vec::<Range<usize>>::new();
    for (source_offset, source_len, pointer_field, entry_id) in sources {
        let source_end = source_offset
            .checked_add(*source_len)
            .context("MENU 회수 슬롯 끝 offset overflow")?;
        ensure!(
            patches.iter().all(|patch| {
                let patch_end = patch.offset.saturating_add(patch.orig_len);
                patch.offset == *source_offset && patch.orig_len == *source_len
                    || patch_end <= *source_offset
                    || source_end <= patch.offset
            }),
            "{entry_id}: MENU 회수 원본 슬롯이 다른 번역 범위와 겹침"
        );
        for target in (*source_offset..source_end).step_by(2) {
            let pointer = load_base
                .checked_add(
                    u32::try_from(target).context("MENU 회수 슬롯 target u32 변환 실패")?,
                )
                .context("MENU 회수 슬롯 target pointer overflow")?;
            let occurrences = pointer_occurrences
                .get(&pointer)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if target == *source_offset {
                ensure!(
                    occurrences == [*pointer_field],
                    "{entry_id}: MENU 회수 원본 시작 참조가 승인 필드 하나가 아님: {occurrences:?}"
                );
            } else {
                ensure!(
                    occurrences.is_empty(),
                    "{entry_id}: MENU 회수 원본 슬롯 내부 0x{target:X} 참조가 남음: {occurrences:?}"
                );
            }
        }
        reclaimed_ranges.push(*source_offset..source_end);
    }

    reclaimed_ranges.sort_by_key(|range| range.start);
    let mut merged_reclaimed = Vec::<Range<usize>>::new();
    for range in reclaimed_ranges {
        if let Some(previous) = merged_reclaimed.last_mut() {
            ensure!(
                previous.end <= range.start,
                "MENU 회수 슬롯이 겹침: {previous:?} / {range:?}"
            );
            if previous.end == range.start {
                previous.end = range.end;
                continue;
            }
        }
        merged_reclaimed.push(range);
    }
    Ok(merged_reclaimed)
}

/// MENU.SEQ의 고정 슬롯 초과 텍스트 중 유일한 4바이트 정렬 포인터로 소비되는
/// 엔트리만 EOF appendix로 보낸다.
///
/// 전체 파일을 splice하지 않으며 원본 포인터 테이블과 후속 데이터의 위치를
/// 보존한다. 원문과 번역의 종료 제어코드가 byte-for-byte 같은 경우만 승격한다.
pub fn apply_seq_patches_menu_append(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
    max_patched_size: usize,
) -> Result<(Vec<u8>, Vec<String>, SeqMenuAppendReport)> {
    let (patched, warnings, report, external) = apply_seq_patches_menu_append_impl(
        seq_data,
        patches,
        table,
        load_base,
        max_patched_size,
        None,
    )?;
    ensure!(
        external.is_none(),
        "외부 MENU continuation을 요청하지 않은 경로에서 payload가 생성됨"
    );
    Ok((patched, warnings, report))
}

/// MENU의 기존 appendix/회수 arena를 먼저 적용한 뒤에도 남는 모든 초과
/// 엔트리를 원본 root 주소에서 합성 `FF01`로 잇는다.
///
/// continuation은 호출자가 증명한 VDP2 cold-catalog 주소부터 연속 배치한다.
/// 실제 FONT16B 저장·양 bank 복제·FF01 bank 선택 hook은 빌드 단계가 책임진다.
pub fn apply_seq_patches_menu_append_with_external_continuation(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
    max_patched_size: usize,
    external_target_address: u32,
) -> Result<(
    Vec<u8>,
    Vec<String>,
    SeqMenuAppendReport,
    SeqMenuExternalContinuation,
)> {
    let (patched, warnings, report, external) = apply_seq_patches_menu_append_impl(
        seq_data,
        patches,
        table,
        load_base,
        max_patched_size,
        Some(external_target_address),
    )?;
    let external = external.context("외부 MENU continuation 계획이 생성되지 않음")?;
    Ok((patched, warnings, report, external))
}

fn apply_seq_patches_menu_append_impl(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
    max_patched_size: usize,
    external_target_address: Option<u32>,
) -> Result<(
    Vec<u8>,
    Vec<String>,
    SeqMenuAppendReport,
    Option<SeqMenuExternalContinuation>,
)> {
    ensure!(
        seq_data.len() <= max_patched_size,
        "MENU 원본 크기 0x{:X}가 workspace 상한 0x{max_patched_size:X}을 넘음",
        seq_data.len()
    );
    let mut seen_offsets: HashMap<usize, &PatchEntry> = HashMap::new();
    for patch in patches {
        if patch.preserve_full {
            ensure!(
                patch.replacements.is_none()
                    && matches!(
                        patch.tokens.last(),
                        Some(TextToken::Ctrl(words))
                            if matches!(
                                words.as_slice(),
                                [0xFF00] | [0xFF01, _, _] | [0xFF08, _, _]
                            )
                    ),
                "{}: MENU preserve_full은 일반 인코딩과 FF00/FF08 direct 또는 FF01 + 32비트 target 종결만 지원함",
                patch.entry_id
            );
        }
        if let Some(previous) = seen_offsets.insert(patch.offset, patch) {
            ensure!(
                previous.orig_len == patch.orig_len
                    && previous.tokens == patch.tokens
                    && previous.replacements == patch.replacements
                    && previous.no_pad == patch.no_pad,
                "MENU 패치 offset 충돌: {} / {} at 0x{:X}",
                previous.entry_id,
                patch.entry_id,
                patch.offset,
            );
        }
    }

    let mut chain_patches: HashMap<&str, &PatchEntry> = HashMap::new();
    let mut preserve_full_relocations = Vec::new();
    let mut eligible_entries = Vec::new();
    let mut unresolved_without_pointer = 0;
    let mut unresolved_multiple_pointers = 0;
    let mut unresolved_unaligned_pointer = 0;
    let mut unresolved_unsupported_context = 0;

    for patch in patches {
        if patch.replacements.is_some() {
            continue;
        }
        let encoded = encode_tokens(&patch.tokens, table)
            .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;
        if encoded.len() <= patch.orig_len {
            continue;
        }
        let end = patch
            .offset
            .checked_add(patch.orig_len)
            .context("MENU 원본 엔트리 끝 offset overflow")?;
        ensure!(
            end <= seq_data.len(),
            "{}: MENU 원본 엔트리가 파일 범위를 벗어남",
            patch.entry_id
        );
        let terminal = terminal_control_bytes(&patch.tokens, &patch.entry_id)?;
        ensure!(
            encoded.ends_with(&terminal),
            "{}: MENU 번역 종료 제어코드 인코딩 불일치",
            patch.entry_id
        );
        ensure!(
            patch.orig_len >= terminal.len()
                && seq_data[end - terminal.len()..end] == terminal,
            "{}: MENU 원문과 번역의 종료 제어코드가 다름",
            patch.entry_id
        );
        if patch.preserve_full {
            if matches!(
                patch.tokens.last(),
                Some(TextToken::Ctrl(words)) if matches!(words.as_slice(), [0xFF01, _, _])
            ) {
                ensure!(
                    chain_patches
                        .insert(patch.entry_id.as_str(), patch)
                        .is_none(),
                    "{}: MENU preserve_full 엔트리가 중복됨",
                    patch.entry_id
                );
                continue;
            }

            let pointer = load_base
                .checked_add(
                    u32::try_from(patch.offset).context("MENU preserve_full target u32 변환 실패")?,
                )
                .context("MENU preserve_full target pointer overflow")?;
            let occurrences = count_pointer_occurrences(seq_data, pointer);
            let pointer_field = match occurrences.as_slice() {
                [field] if field.is_multiple_of(4) => *field,
                [] => bail!(
                    "{}: MENU direct preserve_full 원본 시작 포인터가 없음",
                    patch.entry_id
                ),
                [_] => bail!(
                    "{}: MENU direct preserve_full 포인터가 4바이트 비정렬임: {occurrences:?}",
                    patch.entry_id
                ),
                _ => bail!(
                    "{}: MENU direct preserve_full 원본 시작 포인터가 유일하지 않음: {occurrences:?}",
                    patch.entry_id
                ),
            };
            ensure!(
                menu_pointer_has_supported_context(seq_data, pointer_field, load_base),
                "{}: MENU direct preserve_full 포인터 문맥이 지원되지 않음: 0x{pointer_field:X}",
                patch.entry_id
            );
            preserve_full_relocations.push((
                patch.offset,
                patch.orig_len,
                pointer_field,
                patch.entry_id.as_str(),
                encoded,
            ));
            continue;
        }

        let pointer = load_base
            .checked_add(u32::try_from(patch.offset).context("MENU target offset u32 변환 실패")?)
            .context("MENU target pointer overflow")?;
        let occurrences = count_pointer_occurrences(seq_data, pointer);
        let pointer_field = match occurrences.as_slice() {
            [] => {
                unresolved_without_pointer += 1;
                continue;
            }
            [field] if field.is_multiple_of(4) => *field,
            [_] => {
                unresolved_unaligned_pointer += 1;
                continue;
            }
            _ => {
                unresolved_multiple_pointers += 1;
                continue;
            }
        };
        if !menu_pointer_has_supported_context(seq_data, pointer_field, load_base) {
            unresolved_unsupported_context += 1;
            continue;
        }

        eligible_entries.push((
            patch.offset,
            patch.orig_len,
            pointer_field,
            patch.entry_id.as_str(),
            encoded,
        ));
    }
    eligible_entries.sort_by_key(|(offset, _, _, _, _)| *offset);

    // 호출자가 증명한 workspace 상한 안에서 후보를 소스 순서대로 승인한다.
    // 첫 초과 지점에서 멈추며, 뒤 후보를 빈틈 채우기 용도로 건너뛰어 선택하지
    // 않는다. 이로써 같은 코퍼스는 항상 같은 연속 prefix를 쓴다.
    let mut append_entries = Vec::new();
    let mut appended_ids = HashSet::new();
    let mut selected_bytes = seq_data.len();
    let mut selected_strings = HashSet::new();
    for entry in &eligible_entries {
        let encoded = &entry.4;
        let additional_bytes = if selected_strings.contains(encoded) {
            0
        } else {
            encoded.len()
        };
        let next_selected_bytes = selected_bytes
            .checked_add(additional_bytes)
            .context("MENU appendix 선택 크기 overflow")?;
        if next_selected_bytes > max_patched_size {
            break;
        }
        selected_bytes = next_selected_bytes;
        selected_strings.insert(encoded.clone());
        appended_ids.insert(entry.3);
        append_entries.push(entry.clone());
    }

    // EOF prefix 뒤의 유일 포인터 후보도 전체 문자열을 회수 arena에 직접 둘 수
    // 있는지 소스 순서대로 다시 시도한다. 각 후보의 원본 슬롯까지 새 bin으로
    // 편입한 뒤 기존 FF01 continuation과 필수 preserve_full payload 전체가
    // 동시에 배치되는 경우에만 승인한다. 실패 후보는 고정 슬롯 blocker로 남고,
    // 뒤 후보는 서로 다른 슬롯 형상이 해법이 될 수 있으므로 독립적으로 계속 본다.
    let required_preserve_full_ids = preserve_full_relocations
        .iter()
        .map(|(_, _, _, entry_id, _)| *entry_id)
        .collect::<HashSet<_>>();
    let mut chain_payloads = HashSet::<Vec<u8>>::new();
    for patch in chain_patches.values() {
        let (_, continuation) = split_menu_ff01_overflow(patch, table, load_base, load_base)?;
        chain_payloads.insert(continuation);
    }
    let menu_pointer_end = load_base
        .checked_add(u32::try_from(seq_data.len()).context("MENU 크기 u32 변환 실패")?)
        .context("MENU pointer index 끝 overflow")?;
    let mut pointer_occurrence_index = HashMap::<u32, Vec<usize>>::new();
    for offset in 0..seq_data.len().saturating_sub(3) {
        let pointer = read_seq_u32(seq_data, offset).unwrap();
        if (load_base..menu_pointer_end).contains(&pointer) {
            pointer_occurrence_index
                .entry(pointer)
                .or_default()
                .push(offset);
        }
    }
    let direct_relocation_layout =
        |relocations: &[(usize, usize, usize, &str, Vec<u8>)]|
         -> Result<(Vec<Range<usize>>, Vec<usize>)> {
            let sources = append_entries
                .iter()
                .chain(relocations.iter())
                .map(|(source_offset, source_len, pointer_field, entry_id, _)| {
                    (*source_offset, *source_len, *pointer_field, *entry_id)
                })
                .collect::<Vec<_>>();
            let mut arena = collect_menu_reclaimed_ranges(
                patches,
                &sources,
                load_base,
                &pointer_occurrence_index,
            )?;
            if selected_bytes < max_patched_size {
                arena.push(selected_bytes..max_patched_size);
            }

            let mut payloads = chain_payloads.clone();
            payloads.extend(
                relocations
                    .iter()
                    .map(|(_, _, _, _, encoded)| encoded.clone()),
            );
            let mut lengths = payloads
                .into_iter()
                .map(|payload| payload.len())
                .collect::<Vec<_>>();
            lengths.sort_unstable_by(|left, right| right.cmp(left));
            Ok((arena, lengths))
        };
    let can_pack_direct_relocations =
        |relocations: &[(usize, usize, usize, &str, Vec<u8>)]| -> Result<bool> {
            let (arena, lengths) = direct_relocation_layout(relocations)?;
            Ok(plan_menu_continuation_bins(&arena, &lengths).is_some())
        };
    ensure!(
        can_pack_direct_relocations(&preserve_full_relocations)?,
        "MENU 필수 preserve_full payload를 EOF 여유와 회수 arena에 함께 배치할 수 없음"
    );

    let mut unresolved_reclaim_safety = 0;
    let mut safe_optional_relocations = Vec::new();
    for entry in eligible_entries
        .iter()
        .filter(|entry| !appended_ids.contains(entry.3))
    {
        let mut proposed = preserve_full_relocations.clone();
        proposed.push(entry.clone());
        if direct_relocation_layout(&proposed).is_ok() {
            safe_optional_relocations.push(entry.clone());
        } else {
            unresolved_reclaim_safety += 1;
        }
    }
    safe_optional_relocations.sort_by_key(|entry| {
        (
            entry.4.len().saturating_sub(entry.1),
            entry.0,
            entry.3,
        )
    });

    let mut unresolved_arena_layout = 0;
    for entry in safe_optional_relocations {
        let mut proposed = preserve_full_relocations.clone();
        proposed.push(entry);
        let (arena, lengths) = direct_relocation_layout(&proposed)?;
        if plan_menu_continuation_bins_greedy(&arena, &lengths).is_some() {
            preserve_full_relocations = proposed;
        } else {
            unresolved_arena_layout += 1;
        }
    }
    let unresolved_append_budget =
        unresolved_reclaim_safety + unresolved_arena_layout;

    // 원본 슬롯에는 종결 제어를 보존한 고정 슬롯 fallback을 남기고, 증명된 포인터만
    // appendix로 전환한다.
    let (mut result, mut warnings) = apply_seq_patches(seq_data, patches, table)?;

    let mut appendix_targets: HashMap<Vec<u8>, usize> = HashMap::new();
    for (_, _, pointer_field, entry_id, encoded) in &append_entries {
        let appendix_target = if let Some(&target) = appendix_targets.get(encoded) {
            target
        } else {
            ensure!(
                result.len().is_multiple_of(2),
                "{entry_id}: MENU appendix 시작이 2바이트 정렬이 아님"
            );
            let target = result.len();
            result.extend_from_slice(encoded);
            appendix_targets.insert(encoded.clone(), target);
            target
        };
        let pointer = load_base
            .checked_add(
                u32::try_from(appendix_target).context("MENU appendix target u32 변환 실패")?,
            )
            .context("MENU appendix pointer overflow")?;
        result[*pointer_field..*pointer_field + 4].copy_from_slice(&pointer.to_be_bytes());
    }
    ensure!(
        result.len() == selected_bytes && result.len() <= max_patched_size,
        "MENU appendix 크기 회계 불일치: selected=0x{selected_bytes:X}, actual=0x{:X}, max=0x{max_patched_size:X}",
        result.len()
    );
    let appendix_string_bytes = result.len() - seq_data.len();
    let arena_write_baseline = result.clone();

    // appendix로 포인터를 전환한 원본 슬롯은 더 이상 소비되지 않는다. 다만
    // 다른 번역 범위와 겹치거나 내부 주소를 가리키는 32비트 값이 하나라도
    // 있으면 회수하지 않는다. 명시적으로 전체 보존하는 FF00 엔트리 역시
    // 유일한 포인터를 arena 안의 전체 문자열로 돌린 뒤 원본 슬롯을 회수한다.
    // 이 fail-closed arena에만 FF01 설명의 연속 조각과 direct 전체 문자열을 둔다.
    let mut reclaimed_ranges = Vec::<Range<usize>>::new();
    let reclaimed_sources = append_entries
        .iter()
        .chain(preserve_full_relocations.iter())
        .map(|(source_offset, source_len, pointer_field, entry_id, _)| {
            (*source_offset, *source_len, *pointer_field, *entry_id)
        })
        .collect::<Vec<_>>();
    for (source_offset, source_len, pointer_field, entry_id) in reclaimed_sources {
        let source_end = source_offset
            .checked_add(source_len)
            .context("MENU 회수 슬롯 끝 offset overflow")?;
        ensure!(
            patches.iter().all(|patch| {
                let patch_end = patch.offset.saturating_add(patch.orig_len);
                patch.offset == source_offset && patch.orig_len == source_len
                    || patch_end <= source_offset
                    || source_end <= patch.offset
            }),
            "{entry_id}: MENU 회수 원본 슬롯이 다른 번역 범위와 겹침"
        );
        for target in (source_offset..source_end).step_by(2) {
            let pointer = load_base
                .checked_add(
                    u32::try_from(target).context("MENU 회수 슬롯 target u32 변환 실패")?,
                )
                .context("MENU 회수 슬롯 target pointer overflow")?;
            let occurrences = count_pointer_occurrences(seq_data, pointer);
            if target == source_offset {
                ensure!(
                    occurrences.as_slice() == [pointer_field],
                    "{entry_id}: MENU 회수 원본 시작 참조가 승인 필드 하나가 아님: {occurrences:?}"
                );
            } else {
                ensure!(
                    occurrences.is_empty(),
                    "{entry_id}: MENU 회수 원본 슬롯 내부 0x{target:X} 참조가 남음: {occurrences:?}"
                );
            }
        }
        reclaimed_ranges.push(source_offset..source_end);
    }
    reclaimed_ranges.sort_by_key(|range| range.start);
    let mut merged_reclaimed = Vec::<Range<usize>>::new();
    for range in reclaimed_ranges {
        if let Some(previous) = merged_reclaimed.last_mut() {
            ensure!(
                previous.end <= range.start,
                "MENU appendix 회수 슬롯이 겹침: {previous:?} / {range:?}"
            );
            if previous.end == range.start {
                previous.end = range.end;
                continue;
            }
        }
        merged_reclaimed.push(range);
    }
    let reclaimed_source_bytes = merged_reclaimed
        .iter()
        .map(|range| range.end - range.start)
        .sum::<usize>();
    let reclaimed_audit_ranges = merged_reclaimed.clone();
    let mut arena = merged_reclaimed;
    let eof_arena_index = arena.len();
    if result.len() < max_patched_size {
        arena.push(result.len()..max_patched_size);
    }
    let mut chained_ids = HashSet::new();
    let mut relocated_ids = HashSet::new();
    let mut ff01_continuation_bytes = 0usize;
    let mut direct_relocated_bytes = 0usize;
    let mut chain_entries = chain_patches
        .into_values()
        .map(|patch| {
            let (_, continuation) = split_menu_ff01_overflow(patch, table, load_base, load_base)?;
            Ok((patch, continuation))
        })
        .collect::<Result<Vec<_>>>()?;
    chain_entries.sort_by_key(|(patch, _)| patch.offset);
    let chain_root_audit_ranges = chain_entries
        .iter()
        .map(|(patch, _)| patch.offset..patch.offset + patch.orig_len)
        .collect::<Vec<_>>();
    let mut continuation_groups = Vec::<(Vec<u8>, Vec<&PatchEntry>)>::new();
    for (patch, continuation) in chain_entries {
        if let Some((_, patches)) = continuation_groups
            .iter_mut()
            .find(|(existing, _)| *existing == continuation)
        {
            patches.push(patch);
        } else {
            continuation_groups.push((continuation, vec![patch]));
        }
    }
    continuation_groups.sort_by(|(left_bytes, left_patches), (right_bytes, right_patches)| {
        right_bytes
            .len()
            .cmp(&left_bytes.len())
            .then_with(|| left_patches[0].offset.cmp(&right_patches[0].offset))
    });
    let ff01_unique_continuations = continuation_groups.len();

    let mut relocation_groups =
        Vec::<(Vec<u8>, Vec<(usize, &str)>, usize)>::new();
    for (source_offset, _, pointer_field, entry_id, encoded) in &preserve_full_relocations {
        if let Some((_, consumers, first_source_offset)) = relocation_groups
            .iter_mut()
            .find(|(existing, _, _)| *existing == *encoded)
        {
            consumers.push((*pointer_field, *entry_id));
            *first_source_offset = (*first_source_offset).min(*source_offset);
        } else {
            relocation_groups.push((
                encoded.clone(),
                vec![(*pointer_field, *entry_id)],
                *source_offset,
            ));
        }
    }
    let direct_unique_relocations = relocation_groups.len();

    enum ArenaWork<'a> {
        Ff01 {
            payload: Vec<u8>,
            patches: Vec<&'a PatchEntry>,
            source_offset: usize,
        },
        PreserveFull {
            payload: Vec<u8>,
            consumers: Vec<(usize, &'a str)>,
            source_offset: usize,
        },
    }
    impl ArenaWork<'_> {
        fn payload(&self) -> &[u8] {
            match self {
                Self::Ff01 { payload, .. } | Self::PreserveFull { payload, .. } => payload,
            }
        }

        fn source_offset(&self) -> usize {
            match self {
                Self::Ff01 { source_offset, .. }
                | Self::PreserveFull { source_offset, .. } => *source_offset,
            }
        }
    }

    let mut arena_work = continuation_groups
        .into_iter()
        .map(|(payload, patches)| ArenaWork::Ff01 {
            source_offset: patches[0].offset,
            payload,
            patches,
        })
        .chain(relocation_groups.into_iter().map(
            |(payload, consumers, source_offset)| ArenaWork::PreserveFull {
                payload,
                consumers,
                source_offset,
            },
        ))
        .collect::<Vec<_>>();
    arena_work.sort_by(|left, right| {
        right
            .payload()
            .len()
            .cmp(&left.payload().len())
            .then_with(|| left.source_offset().cmp(&right.source_offset()))
    });
    let arena_lengths = arena_work
        .iter()
        .map(|work| work.payload().len())
        .collect::<Vec<_>>();
    let arena_bins = plan_menu_continuation_bins(&arena, &arena_lengths).with_context(|| {
        format!(
            "MENU 회수 슬롯 arena packing 불가: payloads={arena_lengths:?}, capacities={:?}",
            arena
                .iter()
                .map(|range| range.end - range.start)
                .collect::<Vec<_>>()
        )
    })?;
    for (work, range_index) in arena_work.into_iter().zip(arena_bins) {
        let payload_len = work.payload().len();
        let payload_offset = arena[range_index].start;
        arena[range_index].start += payload_len;
        let payload_target = load_base
            .checked_add(
                u32::try_from(payload_offset)
                    .context("MENU arena payload offset u32 변환 실패")?,
            )
            .context("MENU arena payload pointer overflow")?;
        let payload_end = payload_offset
            .checked_add(payload_len)
            .context("MENU arena payload 끝 overflow")?;
        if payload_end > result.len() {
            ensure!(
                range_index == eof_arena_index && payload_offset == result.len(),
                "MENU EOF arena payload가 비연속 공간을 만들려 함: offset=0x{payload_offset:X}, len=0x{:X}",
                result.len()
            );
            result.resize(payload_end, 0);
        }
        ensure!(
            payload_end <= result.len(),
            "MENU arena payload write가 파일 범위를 벗어남"
        );
        result[payload_offset..payload_end].copy_from_slice(work.payload());

        match work {
            ArenaWork::Ff01 {
                payload: expected_continuation,
                patches,
                ..
            } => {
                ff01_continuation_bytes += payload_len;
                for patch in patches {
                    let entry_id = patch.entry_id.as_str();
                    let (root, continuation) =
                        split_menu_ff01_overflow(patch, table, payload_target, load_base)?;
                    ensure!(
                        continuation == expected_continuation,
                        "{entry_id}: MENU FF01 공유 continuation 내용 drift"
                    );
                    let root_end = patch
                        .offset
                        .checked_add(patch.orig_len)
                        .context("MENU FF01 chain root 끝 overflow")?;
                    ensure!(
                        root_end <= result.len(),
                        "{entry_id}: MENU FF01 chain root write가 파일 범위를 벗어남"
                    );
                    result[patch.offset..root_end].copy_from_slice(&root);
                    chained_ids.insert(entry_id);
                }
            }
            ArenaWork::PreserveFull { consumers, .. } => {
                direct_relocated_bytes += payload_len;
                for (pointer_field, entry_id) in consumers {
                    result[pointer_field..pointer_field + 4]
                        .copy_from_slice(&payload_target.to_be_bytes());
                    relocated_ids.insert(entry_id);
                }
            }
        }
    }

    let mut external_chained_ids = HashSet::new();
    let mut external_chain_root_audit_ranges = Vec::<Range<usize>>::new();
    let mut external_unique_continuations = 0usize;
    let mut external_continuation_bytes = 0usize;
    let external_continuation = if let Some(external_target_address) = external_target_address {
        ensure!(
            external_target_address.is_multiple_of(2),
            "MENU 외부 continuation 시작 주소가 2바이트 정렬이 아님: 0x{external_target_address:08X}"
        );

        let mut external_entries = Vec::new();
        for patch in patches {
            if patch.replacements.is_some()
                || appended_ids.contains(patch.entry_id.as_str())
                || chained_ids.contains(patch.entry_id.as_str())
                || relocated_ids.contains(patch.entry_id.as_str())
            {
                continue;
            }
            let encoded = encode_tokens(&patch.tokens, table)
                .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;
            if encoded.len() > patch.orig_len {
                external_entries.push(patch);
            }
        }
        external_entries.sort_by_key(|patch| (patch.offset, patch.entry_id.as_str()));

        let mut continuation_groups = Vec::<(Vec<u8>, Vec<&PatchEntry>)>::new();
        for patch in external_entries {
            let (_, continuation) =
                split_menu_overflow_chain(patch, table, external_target_address, load_base)?;
            if let Some((_, consumers)) = continuation_groups
                .iter_mut()
                .find(|(existing, _)| *existing == continuation)
            {
                consumers.push(patch);
            } else {
                continuation_groups.push((continuation, vec![patch]));
            }
        }
        continuation_groups.sort_by_key(|(_, consumers)| {
            (consumers[0].offset, consumers[0].entry_id.as_str())
        });

        let mut bytes = Vec::new();
        for (continuation, consumers) in continuation_groups {
            let target = external_target_address
                .checked_add(
                    u32::try_from(bytes.len())
                        .context("MENU 외부 continuation offset u32 변환 실패")?,
                )
                .context("MENU 외부 continuation target overflow")?;
            for patch in consumers {
                let (root, regenerated) =
                    split_menu_overflow_chain(patch, table, target, load_base)?;
                ensure!(
                    regenerated == continuation,
                    "{}: MENU 외부 continuation 내용 drift",
                    patch.entry_id
                );
                let root_end = patch
                    .offset
                    .checked_add(patch.orig_len)
                    .context("MENU 외부 chain root 끝 overflow")?;
                ensure!(
                    root_end <= result.len(),
                    "{}: MENU 외부 chain root write가 파일 범위를 벗어남",
                    patch.entry_id
                );
                result[patch.offset..root_end].copy_from_slice(&root);
                external_chain_root_audit_ranges.push(patch.offset..root_end);
                external_chained_ids.insert(patch.entry_id.as_str());
            }
            bytes.extend_from_slice(&continuation);
            external_unique_continuations += 1;
        }
        external_continuation_bytes = bytes.len();
        Some(SeqMenuExternalContinuation {
            target_address: external_target_address,
            bytes,
        })
    } else {
        None
    };

    warnings.retain(|warning| {
        let entry_id = warning.split(':').next().unwrap_or_default();
        !appended_ids.contains(entry_id)
            && !chained_ids.contains(entry_id)
            && !relocated_ids.contains(entry_id)
            && !external_chained_ids.contains(entry_id)
    });

    // 미승격 초과 엔트리는 번역 전체 보존으로 세지 않지만, 개발 후보에서도
    // 제어 흐름을 깨뜨려서는 안 된다. 마지막 제어와 파라미터가 원문 슬롯
    // tail에 그대로 남는지 MENU 전수에서 fail-closed한다.
    let mut fixed_slot_ff00 = 0;
    let mut fixed_slot_ff01 = 0;
    let mut fixed_slot_ff08 = 0;
    for patch in patches {
        if appended_ids.contains(patch.entry_id.as_str())
            || chained_ids.contains(patch.entry_id.as_str())
            || relocated_ids.contains(patch.entry_id.as_str())
            || external_chained_ids.contains(patch.entry_id.as_str())
            || patch.replacements.is_some()
        {
            continue;
        }
        let encoded = encode_tokens(&patch.tokens, table)
            .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;
        if encoded.len() <= patch.orig_len {
            continue;
        }
        let terminal = terminal_control_bytes(&patch.tokens, &patch.entry_id)?;
        let end = patch
            .offset
            .checked_add(patch.orig_len)
            .context("MENU 고정 슬롯 끝 offset overflow")?;
        ensure!(
            patch.orig_len >= terminal.len()
                && result.get(end - terminal.len()..end) == Some(terminal.as_slice()),
            "{}: MENU 고정 슬롯 fallback이 종결 제어를 보존하지 않음",
            patch.entry_id
        );
        match patch.tokens.last() {
            Some(TextToken::Ctrl(words)) if words.first() == Some(&0xFF00) => {
                fixed_slot_ff00 += 1;
            }
            Some(TextToken::Ctrl(words)) if words.first() == Some(&0xFF01) => {
                fixed_slot_ff01 += 1;
            }
            Some(TextToken::Ctrl(words)) if words.first() == Some(&0xFF08) => {
                fixed_slot_ff08 += 1;
            }
            _ => unreachable!("terminal_control_bytes가 지원 종결 제어를 이미 검증함"),
        }
    }

    ensure!(
        result.len() <= max_patched_size,
        "MENU 최종 크기 0x{:X}가 workspace 상한 0x{max_patched_size:X}을 넘음",
        result.len(),
    );
    let mut arena_write_ranges = reclaimed_audit_ranges;
    arena_write_ranges.extend(chain_root_audit_ranges);
    arena_write_ranges.extend(external_chain_root_audit_ranges);
    arena_write_ranges.extend(
        preserve_full_relocations
            .iter()
            .map(|(_, _, pointer_field, _, _)| *pointer_field..*pointer_field + 4),
    );
    if arena_write_baseline.len() < result.len() {
        arena_write_ranges.push(arena_write_baseline.len()..result.len());
    }
    ensure!(
        arena_write_baseline.len() <= result.len(),
        "MENU arena 단계가 기존 appendix 결과를 축소함"
    );
    for (offset, (&before, &after)) in arena_write_baseline
        .iter()
        .zip(result.iter())
        .enumerate()
    {
        ensure!(
            before == after
                || arena_write_ranges
                    .iter()
                    .any(|range| range.contains(&offset)),
            "MENU arena 단계가 승인되지 않은 offset 0x{offset:X}을 변경함: {before:02X} -> {after:02X}"
        );
    }
    let arena_eof_bytes = result.len() - selected_bytes;

    let report = SeqMenuAppendReport {
        original_size: seq_data.len(),
        patched_size: result.len(),
        max_patched_size,
        appended_entries: append_entries.len(),
        unique_appended_strings: appendix_targets.len(),
        appended_bytes: result.len() - seq_data.len(),
        appendix_string_bytes,
        arena_eof_bytes,
        redirected_pointer_fields: append_entries.len() + relocated_ids.len(),
        direct_relocated_entries: relocated_ids.len(),
        direct_unique_relocations,
        direct_relocated_bytes,
        required_preserve_full_relocated_entries: relocated_ids
            .iter()
            .filter(|entry_id| required_preserve_full_ids.contains(*entry_id))
            .count(),
        auto_relocated_entries: relocated_ids.len() - required_preserve_full_ids.len(),
        ff01_chained_entries: chained_ids.len(),
        ff01_unique_continuations,
        ff01_continuation_bytes,
        external_chained_entries: external_chained_ids.len(),
        external_unique_continuations,
        external_continuation_bytes,
        reclaimed_source_bytes,
        unresolved_without_pointer,
        unresolved_multiple_pointers,
        unresolved_unaligned_pointer,
        unresolved_unsupported_context,
        unresolved_append_budget,
        unresolved_reclaim_safety,
        unresolved_arena_layout,
        fixed_slot_ff00,
        fixed_slot_ff01,
        fixed_slot_ff08,
    };
    Ok((result, warnings, report, external_continuation))
}

fn unique_explicit_text_pointer_field(
    data: &[u8],
    target: usize,
    load_base: u32,
    entry_id: &str,
) -> Result<usize> {
    let pointer = load_base
        .checked_add(u32::try_from(target).context("explicit text target u32 변환 실패")?)
        .context("explicit text target pointer overflow")?;
    let occurrences = count_aligned_pointer_occurrences(data, pointer);
    ensure!(
        occurrences.len() == 1,
        "{entry_id}: explicit text target 0x{pointer:08X} 참조 분모가 1이 아님: {occurrences:?}"
    );
    let field = occurrences[0];
    let prefix_start = field
        .checked_sub(SEQ_EXPLICIT_TEXT_POINTER_PREFIX.len())
        .with_context(|| format!("{entry_id}: explicit text pointer 앞 prefix 공간이 없음"))?;
    ensure!(
        data[prefix_start..field] == SEQ_EXPLICIT_TEXT_POINTER_PREFIX,
        "{entry_id}: 0x{field:X}의 참조가 8404 0032 explicit text 명령이 아님"
    );
    Ok(field)
}

/// SCENE의 고정 슬롯 초과 텍스트를 EOF appendix로 보낸다.
///
/// 전체 파일을 splice하지 않으므로 기존 코드·데이터·주소는 움직이지 않는다. 초과
/// 엔트리가 유일한 `8404 0032` 포인터로 소비된다는 것을 원본에서 증명한 경우에만
/// 해당 필드를 바꾸고, 나머지 엔트리는 기존 in-place 정책을 유지한다.
pub fn apply_seq_patches_explicit_text_append(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
) -> Result<(Vec<u8>, Vec<String>, SeqExplicitTextAppendReport)> {
    // SCENE에서는 8402 0032가 선택창 이외의 명령에도 나타난다. 여섯 포인터가 모두
    // 유효한 완전한 구조만 선택창 후보로 인정한다.
    let choice_blocks = scan_seq_choice_blocks(seq_data, load_base, false)?;
    let mut patch_by_offset = HashMap::new();
    for patch in patches {
        if let Some(previous) = patch_by_offset.insert(patch.offset, patch) {
            bail!(
                "SEQ 패치 offset 중복: {} / {} at 0x{:X}",
                previous.entry_id,
                patch.entry_id,
                patch.offset
            );
        }
    }

    let mut append_entries = Vec::new();
    let mut appended_ids = HashSet::new();
    for patch in patches {
        if patch.replacements.is_some() {
            continue;
        }
        let encoded = encode_tokens(&patch.tokens, table)
            .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;
        if encoded.len() <= patch.orig_len {
            continue;
        }
        ensure!(
            patch.no_pad,
            "{}: explicit text appendix 대상이 no_pad가 아님",
            patch.entry_id
        );
        ensure!(
            encoded.ends_with(&0xFF00u16.to_be_bytes()),
            "{}: explicit text appendix 번역이 FF00으로 끝나지 않음",
            patch.entry_id
        );
        let pointer_field = unique_explicit_text_pointer_field(
            seq_data,
            patch.offset,
            load_base,
            &patch.entry_id,
        )?;
        appended_ids.insert(patch.entry_id.as_str());
        append_entries.push((patch.offset, pointer_field, patch.entry_id.as_str(), encoded));
    }
    append_entries.sort_by_key(|(offset, _, _, _)| *offset);

    let (mut result, mut warnings) = apply_seq_patches(seq_data, patches, table)?;
    warnings.retain(|warning| {
        let entry_id = warning.split(':').next().unwrap_or_default();
        !appended_ids.contains(entry_id)
    });

    let mut appendix_targets: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut redirected_pointer_fields = 0;
    for (_, pointer_field, entry_id, encoded) in &append_entries {
        let appendix_target = if let Some(&target) = appendix_targets.get(encoded) {
            target
        } else {
            ensure!(
                result.len().is_multiple_of(2),
                "{entry_id}: SEQ appendix 시작이 2바이트 정렬이 아님"
            );
            let target = result.len();
            result.extend_from_slice(encoded);
            appendix_targets.insert(encoded.clone(), target);
            target
        };
        let pointer = load_base
            .checked_add(
                u32::try_from(appendix_target).context("appendix target offset u32 변환 실패")?,
            )
            .context("appendix target pointer overflow")?;
        result[*pointer_field..*pointer_field + 4].copy_from_slice(&pointer.to_be_bytes());
        redirected_pointer_fields += 1;
    }

    let expanded_choice_blocks = adjust_translated_choice_geometry(
        &mut result,
        seq_data,
        &choice_blocks,
        &patch_by_offset,
        &[],
    )?;

    let report = SeqExplicitTextAppendReport {
        original_size: seq_data.len(),
        patched_size: result.len(),
        appended_entries: append_entries.len(),
        unique_appended_strings: appendix_targets.len(),
        appended_bytes: result.len() - seq_data.len(),
        redirected_pointer_fields,
        expanded_choice_blocks,
    };
    Ok((result, warnings, report))
}

/// 번역된 choice block 하나가 요구하는 상자 폭.
///
/// 번역 항목이 하나도 없으면 `None`을 돌려주고 호출자는 geometry를 건드리지 않는다.
/// 폭은 두 항목의 실제 셀 폭에서 계산하며, 원본 폭과 가시 화면 폭으로 함께 제한한다.
fn translated_choice_required_width(
    seq_data: &[u8],
    block: &SeqChoiceBlockLayout,
    patch_by_offset: &HashMap<usize, &PatchEntry>,
) -> Result<Option<u16>> {
    let mut required_width = 0;
    let mut minimum_translated_width = 0;
    for target in block.text_targets {
        let width = if let Some(patch) = patch_by_offset.get(&target) {
            let visible_width = choice_ui_width_from_tokens(&patch.tokens, &patch.entry_id)?;
            minimum_translated_width = minimum_translated_width.max(
                visible_width
                    .checked_add(SEQ_CHOICE_TRANSLATED_MIN_MARGIN)
                    .context("choice 최소 안전 여백 폭이 u16 범위를 벗어남")?,
            );
            translated_choice_box_width(&patch.tokens, &patch.entry_id)?
        } else {
            choice_ui_width_from_original(seq_data, target)?
        };
        required_width = required_width.max(width);
    }
    if minimum_translated_width == 0 {
        return Ok(None);
    }

    let original_width = read_seq_u16(seq_data, block.block_offset + SEQ_CHOICE_WIDTH_FIELDS[0])
        .context("choice 원본 width 필드가 파일 범위를 벗어남")?;
    let minimum_width = minimum_translated_width.max(original_width);
    ensure!(
        minimum_width <= SEQ_CHOICE_VISIBLE_RIGHT,
        "choice block 0x{:X}의 최소 안전 폭 0x{minimum_width:X}이 가시 화면 폭 0x{SEQ_CHOICE_VISIBLE_RIGHT:X}을 넘음",
        block.block_offset
    );
    Ok(Some(
        required_width
            .max(original_width)
            .min(SEQ_CHOICE_VISIBLE_RIGHT)
            .max(minimum_width),
    ))
}

/// 번역 항목이 있는 choice block의 x와 두 width를 조절한다.
///
/// `shifts`가 비어 있으면 블록이 결과 버퍼에서 움직이지 않은 경우다. relocation
/// 경로는 splice 누적 시프트를 넘겨 결과 측 블록 위치를 계산한다. 조절한 블록 수를
/// 돌려준다.
fn adjust_translated_choice_geometry(
    result: &mut [u8],
    seq_data: &[u8],
    blocks: &[SeqChoiceBlockLayout],
    patch_by_offset: &HashMap<usize, &PatchEntry>,
    shifts: &[(usize, isize)],
) -> Result<usize> {
    let mut expanded = 0;
    for block in blocks {
        let Some(required_width) =
            translated_choice_required_width(seq_data, block, patch_by_offset)?
        else {
            continue;
        };
        let block_shift = shift_at(shifts, block.block_offset);
        ensure!(
            shift_at(shifts, block.block_offset + SEQ_CHOICE_GEOMETRY_SPAN - 1) == block_shift,
            "choice block 0x{:X}의 geometry 범위 안에서 텍스트 패치가 길이를 바꿈",
            block.block_offset
        );
        let result_block_offset = block
            .block_offset
            .checked_add_signed(block_shift)
            .with_context(|| {
                format!(
                    "choice block 0x{:X}의 relocation 후 위치 계산 실패",
                    block.block_offset
                )
            })?;
        if patch_choice_geometry(result, seq_data, block, result_block_offset, required_width)? {
            expanded += 1;
        }
    }
    Ok(expanded)
}

fn patch_choice_geometry(
    result: &mut [u8],
    original: &[u8],
    block: &SeqChoiceBlockLayout,
    result_block_offset: usize,
    required_width: u16,
) -> Result<bool> {
    let x = read_seq_u16(original, block.block_offset + SEQ_CHOICE_X_FIELD)
        .context("choice x 필드가 파일 범위를 벗어남")?;
    let width_a = read_seq_u16(
        original,
        block.block_offset + SEQ_CHOICE_WIDTH_FIELDS[0],
    )
    .context("choice 첫 width 필드가 파일 범위를 벗어남")?;
    let width_b = read_seq_u16(
        original,
        block.block_offset + SEQ_CHOICE_WIDTH_FIELDS[1],
    )
    .context("choice 둘째 width 필드가 파일 범위를 벗어남")?;
    ensure!(
        width_a == width_b,
        "choice block 0x{:X}의 두 width가 다름: 0x{width_a:04X}/0x{width_b:04X}",
        block.block_offset
    );
    let height_a = read_seq_u16(
        original,
        block.block_offset + SEQ_CHOICE_HEIGHT_FIELDS[0],
    )
    .context("choice 첫 height 필드가 파일 범위를 벗어남")?;
    let height_b = read_seq_u16(
        original,
        block.block_offset + SEQ_CHOICE_HEIGHT_FIELDS[1],
    )
    .context("choice 둘째 height 필드가 파일 범위를 벗어남")?;
    ensure!(
        height_a == height_b,
        "choice block 0x{:X}의 두 height가 다름: 0x{height_a:04X}/0x{height_b:04X}",
        block.block_offset
    );
    let desired_width = required_width.max(width_a);
    let needs_width_growth = desired_width > width_a;
    let exceeds_visible_right =
        u32::from(x) + u32::from(desired_width) > u32::from(SEQ_CHOICE_VISIBLE_RIGHT);
    if !needs_width_growth && !exceeds_visible_right {
        return Ok(false);
    }

    let growth = desired_width - width_a;
    ensure!(
        growth.is_multiple_of(2),
        "choice block 0x{:X} width 증가량이 홀수임",
        block.block_offset
    );
    let centered_x = x.checked_sub(growth / 2).with_context(|| {
        format!(
            "choice block 0x{:X} 중심 보존 중 x underflow",
            block.block_offset
        )
    })?;
    let right_aligned_x = SEQ_CHOICE_VISIBLE_RIGHT
        .checked_sub(desired_width)
        .with_context(|| {
            format!(
                "choice block 0x{:X} 폭 0x{desired_width:X}이 가시 화면을 넘음",
                block.block_offset
            )
        })?;
    let new_x = centered_x.min(right_aligned_x);
    ensure!(
        new_x as u32 + desired_width as u32 <= SEQ_CHOICE_VISIBLE_RIGHT as u32,
        "choice block 0x{:X} geometry가 가시 화면 우측 0x{SEQ_CHOICE_VISIBLE_RIGHT:X}을 넘음",
        block.block_offset
    );

    let x_offset = result_block_offset + SEQ_CHOICE_X_FIELD;
    result
        .get_mut(x_offset..x_offset + 2)
        .context("choice x 필드가 결과 범위를 벗어남")?
        .copy_from_slice(&new_x.to_be_bytes());
    for relative in SEQ_CHOICE_WIDTH_FIELDS {
        let offset = result_block_offset + relative;
        result
            .get_mut(offset..offset + 2)
            .context("choice width 필드가 결과 범위를 벗어남")?
            .copy_from_slice(&desired_width.to_be_bytes());
    }
    Ok(true)
}

/// GA/GR/GS 선택지용 고정 구조 패치.
///
/// 일반 SEQ 패치와 동일하게 원래 슬롯에도 번역을 쓰되, 슬롯을 넘는 direct choice는
/// 전체 인코딩을 2바이트 정렬된 EOF appendix에 추가한다. 원본 target 값이 파일 안에서
/// 해당 choice field에만 존재할 때만 포인터를 바꾼다. 선택창 폭은 두 항목의 실제 16px
/// 글리프 셀 수로 계산하고, 필요한 블록에서만 두 width와 x를 함께 조절한다.
pub fn apply_seq_patches_choice_append(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
) -> Result<(Vec<u8>, Vec<String>, SeqChoiceAppendReport)> {
    let blocks = parse_seq_choice_blocks(seq_data, load_base)?;
    let mut target_fields: HashMap<usize, Vec<usize>> = HashMap::new();
    for block in &blocks {
        for (&target, &field) in block.text_targets.iter().zip(&block.text_pointer_fields) {
            target_fields.entry(target).or_default().push(field);
        }
    }

    let mut patch_by_offset = HashMap::new();
    for patch in patches {
        if let Some(previous) = patch_by_offset.insert(patch.offset, patch) {
            bail!(
                "SEQ 패치 offset 중복: {} / {} at 0x{:X}",
                previous.entry_id,
                patch.entry_id,
                patch.offset
            );
        }
    }

    let mut append_entries = Vec::new();
    let mut appended_ids = HashSet::new();
    for patch in patches {
        if patch.replacements.is_some() {
            continue;
        }
        let encoded = encode_tokens(&patch.tokens, table)
            .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;
        if encoded.len() <= patch.orig_len || !target_fields.contains_key(&patch.offset) {
            continue;
        }
        ensure!(
            patch.no_pad,
            "{}: direct choice appendix 대상이 no_pad가 아님",
            patch.entry_id
        );
        choice_ui_width_from_tokens(&patch.tokens, &patch.entry_id)?;

        let pointer = load_base
            .checked_add(u32::try_from(patch.offset).context("choice target offset u32 변환 실패")?)
            .context("choice target pointer overflow")?;
        let occurrences = count_aligned_pointer_occurrences(seq_data, pointer);
        let mut expected_fields = target_fields[&patch.offset].clone();
        expected_fields.sort_unstable();
        ensure!(
            occurrences == expected_fields,
            "{}: direct choice target 0x{:08X} 참조 분모 불일치: expected {:?}, got {:?}",
            patch.entry_id,
            pointer,
            expected_fields,
            occurrences
        );
        appended_ids.insert(patch.entry_id.as_str());
        append_entries.push((patch.offset, patch.entry_id.as_str(), encoded));
    }
    append_entries.sort_by_key(|(offset, _, _)| *offset);

    let (mut result, mut warnings) = apply_seq_patches(seq_data, patches, table)?;
    warnings.retain(|warning| {
        let entry_id = warning.split(':').next().unwrap_or_default();
        !appended_ids.contains(entry_id)
    });

    let mut redirected_pointer_fields = 0;
    for (source_target, entry_id, encoded) in &append_entries {
        ensure!(
            result.len().is_multiple_of(2),
            "{entry_id}: SEQ appendix 시작이 2바이트 정렬이 아님"
        );
        let appendix_target = result.len();
        result.extend_from_slice(encoded);
        let pointer = load_base
            .checked_add(
                u32::try_from(appendix_target).context("appendix target offset u32 변환 실패")?,
            )
            .context("appendix target pointer overflow")?;
        for &field in &target_fields[source_target] {
            result[field..field + 4].copy_from_slice(&pointer.to_be_bytes());
            redirected_pointer_fields += 1;
        }
    }

    let expanded_choice_blocks =
        adjust_translated_choice_geometry(&mut result, seq_data, &blocks, &patch_by_offset, &[])?;

    let report = SeqChoiceAppendReport {
        original_size: seq_data.len(),
        patched_size: result.len(),
        appended_entries: append_entries.len(),
        appended_bytes: result.len() - seq_data.len(),
        redirected_pointer_fields,
        expanded_choice_blocks,
    };
    Ok((result, warnings, report))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SeqPointerCandidate {
    field_offset: usize,
    target_offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeqPointerRelocation {
    pub original_field_offset: usize,
    pub relocated_field_offset: usize,
    pub original_target_offset: usize,
    pub relocated_target_offset: usize,
    pub field_shift: isize,
    pub target_shift: isize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeqRelocationReport {
    pub original_size: usize,
    pub relocated_size: usize,
    pub pointer_candidates: usize,
    pub pointer_fields_moved: usize,
    pub pointer_values_changed: usize,
    pub relocations: Vec<SeqPointerRelocation>,
}

/// relocation 패치에 선택창 geometry 조절을 더한 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqChoiceRelocationReport {
    pub relocation: SeqRelocationReport,
    pub expanded_choice_blocks: usize,
}

fn overlaps_patch_range(
    offset: usize,
    len: usize,
    patch_infos: &[(usize, usize, Vec<u8>)],
) -> bool {
    let end = offset.saturating_add(len);
    patch_infos.iter().any(|(patch_offset, orig_len, _)| {
        let patch_end = patch_offset.saturating_add(*orig_len);
        offset < patch_end && end > *patch_offset
    })
}

fn collect_seq_pointer_candidates(
    seq_data: &[u8],
    patch_infos: &[(usize, usize, Vec<u8>)],
    load_base: u32,
) -> Vec<SeqPointerCandidate> {
    let base = load_base as u64;
    let limit = base + seq_data.len() as u64;
    let mut candidates = Vec::new();

    let mut i = 0;
    while i + 3 < seq_data.len() {
        if overlaps_patch_range(i, 4, patch_infos) {
            i += 2;
            continue;
        }

        let val = u32::from_be_bytes([
            seq_data[i],
            seq_data[i + 1],
            seq_data[i + 2],
            seq_data[i + 3],
        ]);
        let val64 = val as u64;
        if val64 >= base && val64 < limit {
            candidates.push(SeqPointerCandidate {
                field_offset: i,
                target_offset: (val64 - base) as usize,
            });
            i += 4;
            continue;
        }
        i += 2;
    }

    candidates
}

fn shifted_offset(offset: usize, shift: isize, label: &str) -> Result<usize> {
    let shifted = offset as isize + shift;
    ensure!(
        shifted >= 0,
        "{} relocation underflow: offset=0x{:X}, shift={}",
        label,
        offset,
        shift
    );
    Ok(shifted as usize)
}

fn relocate_seq_pointers_from_original(
    result: &mut [u8],
    seq_data: &[u8],
    patch_infos: &[(usize, usize, Vec<u8>)],
    shifts: &[(usize, isize)],
    load_base: u32,
) -> Result<Vec<SeqPointerRelocation>> {
    let candidates = collect_seq_pointer_candidates(seq_data, patch_infos, load_base);
    let mut relocations = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let field_shift = shift_at(shifts, candidate.field_offset);
        let target_shift = shift_at(shifts, candidate.target_offset);
        let field_offset = shifted_offset(
            candidate.field_offset,
            field_shift,
            "SEQ pointer field",
        )?;
        let target_offset = shifted_offset(
            candidate.target_offset,
            target_shift,
            "SEQ pointer target",
        )?;

        ensure!(
            field_offset + 4 <= result.len(),
            "SEQ pointer field moved outside buffer: original=0x{:X}, new=0x{:X}, len={}",
            candidate.field_offset,
            field_offset,
            result.len()
        );
        let new_val = load_base as u64 + target_offset as u64;
        ensure!(
            new_val <= u32::MAX as u64,
            "SEQ pointer target overflows u32: base=0x{:X}, target=0x{:X}",
            load_base,
            target_offset
        );
        result[field_offset..field_offset + 4].copy_from_slice(&(new_val as u32).to_be_bytes());
        relocations.push(SeqPointerRelocation {
            original_field_offset: candidate.field_offset,
            relocated_field_offset: field_offset,
            original_target_offset: candidate.target_offset,
            relocated_target_offset: target_offset,
            field_shift,
            target_shift,
        });
    }

    Ok(relocations)
}

/// SEQ 포인터 relocation 패치.
///
/// 텍스트를 자유 크기로 splice한 뒤, Choice Block 내 포인터와
/// 헤더 테이블 포인터를 ShiftTable로 업데이트.
pub fn apply_seq_patches_choice_block(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
) -> Result<(Vec<u8>, Vec<String>)> {
    let (result, warnings, _) =
        apply_seq_patches_choice_block_audited(seq_data, patches, table, load_base)?;
    Ok((result, warnings))
}

/// SEQ 포인터 relocation 패치와 후보별 이동 보고서를 함께 반환한다.
pub fn apply_seq_patches_choice_block_audited(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
) -> Result<(Vec<u8>, Vec<String>, SeqRelocationReport)> {
    let (result, warnings, report, _) =
        apply_seq_patches_choice_block_impl(seq_data, patches, table, load_base, false)?;
    Ok((result, warnings, report))
}

/// relocation 경로에 번역 choice geometry 조절을 더한 패치.
///
/// GAME/MAP처럼 텍스트를 자유 크기로 splice하는 파일에서도 선택창은 GA/GR/GS·SCENE과
/// 같은 폭·viewport 계약을 따른다. 번역 항목이 있는 블록만 두 width와 x를 함께 조절하고,
/// 높이와 항목 간격은 바꾸지 않는다.
pub fn apply_seq_patches_choice_block_with_geometry(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
) -> Result<(Vec<u8>, Vec<String>, SeqChoiceRelocationReport)> {
    let (result, warnings, relocation, expanded_choice_blocks) =
        apply_seq_patches_choice_block_impl(seq_data, patches, table, load_base, true)?;
    Ok((
        result,
        warnings,
        SeqChoiceRelocationReport {
            relocation,
            expanded_choice_blocks,
        },
    ))
}

fn apply_seq_patches_choice_block_impl(
    seq_data: &[u8],
    patches: &[PatchEntry],
    table: &GlyphTable,
    load_base: u32,
    adjust_choice_geometry: bool,
) -> Result<(Vec<u8>, Vec<String>, SeqRelocationReport, usize)> {
    let warnings = Vec::new();

    // 인코딩 + 패치 정보 수집
    let mut patch_infos: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    for patch in patches {
        let encoded = encode_tokens(&patch.tokens, table)
            .with_context(|| format!("엔트리 {} 인코딩 실패", patch.entry_id))?;
        patch_infos.push((patch.offset, patch.orig_len, encoded));
    }
    patch_infos.sort_by_key(|(off, _, _)| *off);

    // ShiftTable 구축
    let mut shifts: Vec<(usize, isize)> = Vec::new();
    let mut cumulative: isize = 0;
    for &(off, orig_len, ref new_bytes) in &patch_infos {
        let delta = new_bytes.len() as isize - orig_len as isize;
        cumulative += delta;
        shifts.push((off + orig_len, cumulative));
    }

    // 역순 splice
    let mut result = seq_data.to_vec();
    for &(off, orig_len, ref new_bytes) in patch_infos.iter().rev() {
        let end = off + orig_len;
        ensure!(
            end <= result.len(),
            "SEQ 패치 범위 초과: offset=0x{:X}, len={}, buf_len={}",
            off,
            orig_len,
            result.len()
        );
        result.splice(off..end, new_bytes.iter().copied());
    }

    // 포인터 relocation: 원본 파일에서 포인터처럼 보였던 32비트 위치만 갱신한다.
    // 결과 버퍼 전체를 다시 스캔하면 새 번역 텍스트의 우연한 0x002xxxxx 값까지
    // 포인터로 오인할 수 있다.
    let relocations =
        relocate_seq_pointers_from_original(&mut result, seq_data, &patch_infos, &shifts, load_base)?;
    let report = SeqRelocationReport {
        original_size: seq_data.len(),
        relocated_size: result.len(),
        pointer_candidates: relocations.len(),
        pointer_fields_moved: relocations
            .iter()
            .filter(|entry| entry.field_shift != 0)
            .count(),
        pointer_values_changed: relocations
            .iter()
            .filter(|entry| entry.target_shift != 0)
            .count(),
        relocations,
    };

    let expanded_choice_blocks = if adjust_choice_geometry {
        let blocks = parse_seq_choice_blocks(seq_data, load_base)?;
        let mut patch_by_offset = HashMap::new();
        for patch in patches {
            if let Some(previous) = patch_by_offset.insert(patch.offset, patch) {
                bail!(
                    "SEQ 패치 offset 중복: {} / {} at 0x{:X}",
                    previous.entry_id,
                    patch.entry_id,
                    patch.offset
                );
            }
        }
        adjust_translated_choice_geometry(
            &mut result,
            seq_data,
            &blocks,
            &patch_by_offset,
            &shifts,
        )?
    } else {
        0
    };

    Ok((result, warnings, report, expanded_choice_blocks))
}

/// 고정 슬롯 개발 fallback.
///
/// 마지막 제어 토큰 전체를 슬롯 tail에 보존하고, 앞쪽 토큰은 경계를 깨지 않는
/// 범위에서만 복사한다. 남는 공간은 마지막 제어 앞에 0x0080으로 채운다. 이
/// 함수의 성공은 번역 전체 보존을 뜻하지 않으며 호출자는 release blocker로
/// 계속 보고해야 한다.
fn truncate_tokens_preserving_terminal(
    tokens: &[TextToken],
    table: &GlyphTable,
    max_len: usize,
    entry_id: &str,
) -> Result<Vec<u8>> {
    ensure!(
        max_len.is_multiple_of(2),
        "{entry_id}: SEQ 고정 슬롯 길이가 2바이트 정렬이 아님: {max_len}"
    );
    let terminal_words = match tokens.last() {
        Some(TextToken::Ctrl(words)) if !words.is_empty() => words,
        _ => bail!("{entry_id}: 초과 SEQ 번역이 마지막 제어 토큰으로 끝나지 않음"),
    };
    let mut terminal = Vec::with_capacity(terminal_words.len() * 2);
    for word in terminal_words {
        terminal.extend_from_slice(&word.to_be_bytes());
    }
    ensure!(
        terminal.len() <= max_len,
        "{entry_id}: 종결 제어 {}B가 고정 슬롯 {}B를 초과함",
        terminal.len(),
        max_len
    );
    let body_budget = max_len - terminal.len();
    let mut result = Vec::with_capacity(max_len);

    'tokens: for token in &tokens[..tokens.len() - 1] {
        match token {
            TextToken::Text(text) => {
                for ch in text.chars() {
                    if result.len() + 2 > body_budget {
                        break 'tokens;
                    }
                    let tile_code = table.encode_char(ch).with_context(|| {
                        format!("{entry_id}: 글리프 테이블에 없는 문자: '{ch}'")
                    })?;
                    result.extend_from_slice(&tile_code.to_be_bytes());
                }
            }
            TextToken::Ctrl(words) => {
                let token_len = words.len() * 2;
                if result.len() + token_len > body_budget {
                    break;
                }
                for word in words {
                    result.extend_from_slice(&word.to_be_bytes());
                }
            }
            TextToken::Tile(code) => {
                if result.len() + 2 > body_budget {
                    break;
                }
                result.extend_from_slice(&code.to_be_bytes());
            }
            TextToken::Newline => {
                if result.len() + 2 > body_budget {
                    break;
                }
                result.extend_from_slice(&0xFF02u16.to_be_bytes());
            }
        }
    }

    while result.len() < body_budget {
        result.extend_from_slice(&0x0080u16.to_be_bytes());
    }
    result.extend_from_slice(&terminal);
    ensure!(
        result.len() == max_len,
        "{entry_id}: 고정 슬롯 fallback 결과 크기 drift"
    );
    Ok(result)
}

/// ShiftTable에서 주어진 원본 오프셋의 누적 시프트 조회
fn shift_at(shifts: &[(usize, isize)], orig_offset: usize) -> isize {
    // 이진 탐색: orig_offset 이전에 끝나는 마지막 패치의 누적 시프트
    let idx = shifts.partition_point(|&(end, _)| end <= orig_offset);
    if idx == 0 {
        0
    } else {
        shifts[idx - 1].1
    }
}

#[cfg(test)]
#[path = "encoder_tests.rs"]
mod tests;

use std::collections::HashSet;

use crate::text::glyph::GlyphTable;
use crate::text::script::{
    bytes_to_hex, format_control, ScriptDump, ScriptEntry, TranslationStatus,
};

/// MES 제어코드의 16-bit word 파라미터 개수
pub fn control_code_param_count(code: u16) -> usize {
    match code {
        0xFF00 => 0, // 메시지 끝
        0xFF01 => 2, // MENU 설명 종료/복귀
        0xFF02 => 0, // 줄바꿈
        0xFF05 => 1, // 라인 끝
        0xFF06 => 2, // 화자 설정
        0xFF08 => 2, // MENU 설명 종료/복귀
        0xFF0A => 0, // 마커
        0xFF0F => 1, // 씬 초기화
        0xFF10 => 1, // SEQ 제어
        0xFF11 => 1, // SEQ 제어
        0xFF13..=0xFF18 => 1, // SEQ 제어
        0xFF19 => 5, // 디스플레이 설정
        0xFF1A => 0, // 구분자
        0xFF1B => 2, // 마커
        0xFF1C..=0xFF1F => 1, // SEQ 제어
        0xFF20 => 4, // 씬/디스플레이
        _ => 0,      // 미확인: 파라미터 없다고 가정
    }
}

/// MES 포인터 테이블 파싱. (포인터 목록, base address) 반환.
pub fn parse_pointer_table(data: &[u8]) -> (Vec<u32>, u32) {
    let mut ptrs = Vec::new();
    for i in (0..data.len()).step_by(4) {
        if i + 3 >= data.len() {
            break;
        }
        let v = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        let hi16 = v >> 16;
        // Saturn Work RAM Low: 0x0020xxxx ~ 0x002Bxxxx
        if !(0x0020..=0x002B).contains(&hi16) {
            break;
        }
        ptrs.push(v);
    }
    if ptrs.is_empty() {
        return (ptrs, 0);
    }
    // base = min(ptrs) - table_size: 최소 포인터가 테이블 직후 데이터를 가리킴
    let min_ptr = *ptrs.iter().min().unwrap();
    let base = min_ptr - (ptrs.len() as u32) * 4;
    (ptrs, base)
}

/// MES 파일을 파싱하여 ScriptDump 생성.
pub fn parse_mes(data: &[u8], source_name: &str, table: &GlyphTable) -> ScriptDump {
    let prefix = source_name
        .trim_end_matches(".MES")
        .trim_end_matches(".mes");

    let (ptrs, base) = parse_pointer_table(data);
    let digest = md5::compute(data);

    let mut entries = Vec::new();
    let mut filtered = Vec::new();

    // 중복 포인터 추적: 같은 오프셋 → 같은 메시지는 한 번만
    let mut seen_offsets = HashSet::new();

    for (ptr_idx, &ptr) in ptrs.iter().enumerate() {
        let offset = (ptr - base) as usize;
        if offset >= data.len() {
            continue;
        }

        // 중복 포인터 스킵 (첫 번째만 처리)
        if !seen_offsets.insert(offset) {
            continue;
        }

        let msg_end = find_message_end(data, offset);
        let (text, raw_bytes, has_text_glyph) = decode_message(data, offset, msg_end, table);

        let entry = ScriptEntry {
            id: format!("{}_P{:03}", prefix, ptr_idx),
            offset: format!("0x{:04X}", offset),
            raw_hex: bytes_to_hex(&raw_bytes),
            text,
            ko: None,
            status: TranslationStatus::default(),
            review_status: Default::default(),
            notes: String::new(),
            replacements: Vec::new(),
            no_pad: false,
            preserve_full: false,
        };

        if has_text_glyph {
            entries.push(entry);
        } else {
            filtered.push(entry);
        }
    }

    ScriptDump {
        source: source_name.to_string(),
        source_md5: format!("{:x}", digest),
        entries,
        filtered,
    }
}

/// FF00을 찾아 메시지 끝 오프셋을 반환
fn find_message_end(data: &[u8], start: usize) -> usize {
    let mut pos = start;
    while pos + 1 < data.len() {
        let hi = data[pos];
        let lo = data[pos + 1];
        if hi == 0xFF && lo == 0x00 {
            return pos + 2; // FF00 포함
        }
        if hi == 0xFF {
            let code = u16::from_be_bytes([hi, lo]);
            let params = control_code_param_count(code);
            pos += 2 + params * 2;
        } else {
            pos += 2;
        }
    }
    data.len()
}

/// 메시지를 디코딩. (text, raw_bytes, has_text_glyph) 반환.
fn decode_message(
    data: &[u8],
    start: usize,
    end: usize,
    table: &GlyphTable,
) -> (String, Vec<u8>, bool) {
    let mut text = String::new();
    let raw_bytes = data[start..end].to_vec();
    let mut has_text_glyph = false;
    let mut pos = start;

    while pos + 1 < end {
        let hi = data[pos];
        let lo = data[pos + 1];
        let word = u16::from_be_bytes([hi, lo]);

        if hi == 0xFF {
            let param_count = control_code_param_count(word);
            let mut params = Vec::new();
            for i in 0..param_count {
                let poff = pos + 2 + i * 2;
                if poff + 1 < end {
                    params.push(u16::from_be_bytes([data[poff], data[poff + 1]]));
                }
            }

            if word == 0xFF02 {
                text.push('\n');
            } else {
                text.push_str(&format_control(word, &params));
            }

            pos += 2 + param_count * 2;
        } else {
            let ch = table.decode(word);
            if table.is_text_glyph(word) {
                has_text_glyph = true;
            }
            text.push_str(&ch);
            pos += 2;
        }
    }

    (text, raw_bytes, has_text_glyph)
}

#[cfg(test)]
#[path = "mes_tests.rs"]
mod tests;

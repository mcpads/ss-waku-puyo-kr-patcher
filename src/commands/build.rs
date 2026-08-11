//! `build` 커맨드: 번역 패치 ROM 빌드.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, ensure};

use wakuwaku_puyo::compression;
use wakuwaku_puyo::disc::{DiscImage, Iso9660, TrackedDisc};
use wakuwaku_puyo::font::korean;
use wakuwaku_puyo::pipeline;
use wakuwaku_puyo::text;
use sh2::{
    self, Instruction as Sh2, Reference, Register as Reg, Sh2 as Sh2Profile,
};
use typed_isa_core::{ControlAction, ControlTarget, ReferenceKind, StaticSemantics};

/// ROM에서 파일 추출 + CNX 압축 해제. (데이터, 서브타입, 원본압축크기, LBA) 반환.
/// `default_subtype`은 CNX가 아닌 경우 사용할 기본 서브타입 (예: `*b"bit"`, `*b"mes"`, `*b"seq"`).
fn extract_and_decompress(
    disc: &DiscImage,
    iso: &Iso9660,
    filename: &str,
    default_subtype: [u8; 3],
) -> Result<(Vec<u8>, [u8; 3], usize, u32)> {
    let entry = iso
        .find_file(disc, filename)?
        .ok_or_else(|| anyhow::anyhow!("{} 파일 못 찾음", filename))?;
    let compressed = iso.extract_file(disc, &entry)?;
    let lba = entry.lba;
    let orig_len = compressed.len();
    let subtype = if compression::is_cnx(&compressed) {
        compression::parse_header(&compressed)
            .map(|h| h.subtype)
            .unwrap_or(default_subtype)
    } else {
        default_subtype
    };
    let data = if compression::is_cnx(&compressed) {
        compression::decompress(&compressed)?
    } else {
        compressed
    };
    Ok((data, subtype, orig_len, lba))
}

/// `extract_and_decompress` + 패치 후 압축 + 디스크 쓰기.
fn write_patched_file(
    tracked: &mut TrackedDisc,
    iso: &Iso9660,
    filename: &str,
    data: &[u8],
    subtype: &[u8; 3],
    orig_compressed_len: usize,
    lba: u32,
) -> Result<pipeline::WriteResult> {
    let recompressed = compression::compress(data, subtype);
    pipeline::write_compressed_file(
        tracked,
        iso,
        filename,
        &recompressed,
        orig_compressed_len,
        lba,
    )
}

const MAIN_BIN_LOAD_ADDR: u32 = 0x06004000;
const MAIN_FILE_RECORD_TABLE_ADDR: u32 = 0x0603_CC94;
const MAIN_FILE_RECORD_SIZE: usize = 28;
const MAIN_FILE_RECORD_DECOMPRESSED_SIZE_OFFSET: usize = 0x0C;
const MAIN_FILE_RECORD_NAME_POINTER_OFFSET: usize = 0x10;
// 전투 외침은 0x0603BDFE의 `MOV #24,R1`과 0x0603BE6C의 base literal을
// 통해 `base + index * 24`로 참조된다. JSON scanner의 leading-zero 구간은
// 저장 슬롯이 아니라 앞 엔트리의 남은 셀이므로 번역 시작점을 그 구간으로
// 당기면 런타임 포인터가 앞 글자를 건너뛴다.
const BINARY_TEXT_TABLE_ADDR: u32 = 0x0608_0A98;
const BINARY_TEXT_ENTRY_SIZE: usize = 24;
const BINARY_TEXT_ENTRY_COUNT: usize = 87;
const BINARY_TEXT_STRIDE_INSTRUCTION_ADDR: u32 = 0x0603_BDFE;
const BINARY_TEXT_TABLE_LITERAL_ADDR: u32 = 0x0603_BE6C;
// Runtime file-record trace: MENU.SEQ is loaded at physical 0x216000 and the
// next low-RAM file buffer starts at physical 0x22DC00.
const MENU_SEQ_LOAD_ADDR: u32 = 0x0021_6000;
const MENU_SEQ_WORKSPACE_END_ADDR: u32 = 0x0022_DC00;
const MENU_SEQ_MAX_SIZE: usize = (MENU_SEQ_WORKSPACE_END_ADDR - MENU_SEQ_LOAD_ADDR) as usize;
const MENU_FF01_HANDLER_ADDR: u32 = 0x0600_B960;
const MENU_FF01_DISPATCH_ADDR: u32 = 0x0607_8314;
const MENU_UNSUPPORTED_CONTROL_HANDLER_ADDR: u32 = 0x0600_B93C;
// FF16~FF18은 전체 authoritative 번역 코퍼스의 원문/번역 모두에서 쓰이지
// 않는 SEQ 제어코드다. 세 handler는 영구 main-code island
// 0x0600C514..0x0600C587을 연속으로 소유한다. 장면 loader가 덮는 BSS zero
// gap이 아니라 1F 이후에도 보존되는 이 island에 FF01 bank wrapper를 둔다.
// 원래 세 dispatch는 unsupported handler로 닫아 wrapper 중간 진입을 막는다.
const MENU_FF01_BANK_WRAPPER_ADDR: u32 = 0x0600_C514;
const MENU_FF01_BANK_WRAPPER_STORAGE_SIZE: usize = 0x74;
const MENU_FF01_RECLAIMED_CONTROL_DISPATCHES: [(u32, u32); 3] = [
    (0x0607_8368, 0x0600_C514), // FF16
    (0x0607_836C, 0x0600_C548), // FF17
    (0x0607_8370, 0x0600_C568), // FF18
];
const MENU_FF01_RECLAIMED_CONTROL_CODES: [u16; 3] = [0xFF16, 0xFF17, 0xFF18];
const MENU_FF01_RECLAIMED_HANDLER_WORDS: [u16; 58] = [
    0x2FE6, 0x4F22, 0x6EF3, 0xD209, 0xD009, 0xE700, 0xE640, 0x6322, 0xE500, 0x6133,
    0x7102, 0x2212, 0x6431, 0xE100, 0x644D, 0x400B, 0x2F16, 0x6FE3, 0x4F26, 0x000B,
    0x6EF6, 0x0009, 0x0608, 0x6E08, 0x0600, 0xD90C, 0x2FE6, 0x6EF3, 0xD204, 0x6322,
    0xD704, 0x6133, 0x7102, 0x2212, 0x6131, 0x2711, 0x000B, 0x6EF6, 0x0608, 0x6E08,
    0x0607, 0x8300, 0x2FE6, 0x6EF3, 0xD205, 0x6322, 0x9007, 0x6133, 0x7102, 0x2212,
    0x7301, 0x6130, 0x0414, 0x000B, 0x6EF6, 0x008D, 0x0608, 0x6E08,
];
const MENU_TEXT_POINTER_GLOBAL_ADDR: u32 = 0x0608_6E08;
// 설정 화면의 동적 값은 원문 슬롯의 시작 좌표를 그대로 쓰고, 선택 중인 문자열만
// 다시 그린다. 번역이 원문보다 짧으면 이전 값의 우측 PND와 포커스 팔레트가 남으므로
// 이 필드들만 원문 표시 폭까지 공백으로 채워 union 영역을 지운다. X0281 같은
// wrapper 엔트리는 E437 같은 실제 값 엔트리를 한 칸 앞에서 겹쳐 포함하므로 양쪽을
// 같은 최종 바이트열로 맞춰야 스캔 순서와 무관하게 패딩이 보존된다.
const MENU_SETTINGS_VALUE_LAYOUTS: [(&str, usize); 20] = [
    ("MENU_SEQ_E437", 0),
    ("MENU_SEQ_E438", 0),
    ("MENU_SEQ_E439", 1),
    ("MENU_SEQ_E440", 0),
    ("MENU_SEQ_E441", 0),
    ("MENU_SEQ_E442", 1),
    ("MENU_SEQ_E443", 0),
    ("MENU_SEQ_E444", 0),
    ("MENU_SEQ_E445", 0),
    ("MENU_SEQ_E446", 0),
    ("MENU_SEQ_X0281", 1),
    ("MENU_SEQ_X0282", 1),
    ("MENU_SEQ_X0283", 1),
    ("MENU_SEQ_X0284", 1),
    ("MENU_SEQ_X0285", 1),
    ("MENU_SEQ_X0286", 1),
    ("MENU_SEQ_X0287", 1),
    ("MENU_SEQ_X0288", 1),
    ("MENU_SEQ_X0289", 1),
    ("MENU_SEQ_X0290", 1),
];
const MENU_SETTINGS_VALUE_OVERLAPS: [(&str, &str); 7] = [
    ("MENU_SEQ_X0281", "MENU_SEQ_E437"),
    ("MENU_SEQ_X0282", "MENU_SEQ_E438"),
    ("MENU_SEQ_X0285", "MENU_SEQ_E441"),
    ("MENU_SEQ_X0286", "MENU_SEQ_E443"),
    ("MENU_SEQ_X0287", "MENU_SEQ_E444"),
    ("MENU_SEQ_X0289", "MENU_SEQ_E445"),
    ("MENU_SEQ_X0290", "MENU_SEQ_E446"),
];
const FONT16B_RECORD_SIZE_ADDR: u32 = 0x06044790;
const FONT16B_ORIGINAL_SIZE: u32 = 0x0001_FE00;
const MEMCPY_ADDR: u32 = 0x0600_A8A0;
const RUNTIME_FONT_SENTINEL_OFFSET: usize = 0x6300;
const VDP2_FONT_BASE_ADDR: u32 = 0x25E0_0000;
const OVERFLOW_GLYPH_VIRTUAL_CODE: u16 = 0xF000;
// FONT16B.CEL의 실제 16x16 글리프 끝(0x1FF00)과 cold catalog 시작
// (0x20000) 사이의 256바이트 정렬 패딩. SH-2에서 VDP2 VRAM 코드를
// 직접 실행하므로 0WAKUPUY.BIN의 함수나 Work RAM 전역을 덮지 않는다.
const OVERFLOW_GLYPH_WRAPPER_OFFSET: usize = 0x0001_FF00;
const OVERFLOW_GLYPH_WRAPPER_ADDR: u32 = VDP2_FONT_BASE_ADDR + OVERFLOW_GLYPH_WRAPPER_OFFSET as u32;
const OVERFLOW_GLYPH_WRAPPER_SIZE: usize = 248;
const OVERFLOW_GLYPH_WRAPPER_STORAGE_SIZE: usize = 0x100;
const OVERFLOW_GLYPH_BANK_STRIDE: u32 = 0x0004_0000;
const OVERFLOW_GLYPH_BANK_MARKER_OFFSET: usize =
    OVERFLOW_GLYPH_WRAPPER_OFFSET + 0xF8;
const OVERFLOW_GLYPH_BANK_MARKER_WORDS: [u32; 2] = [0x4F47_4331, 0x4241_4E4B];
const OVERFLOW_GLYPH_BYTES: usize = 4 * korean::TILE_BYTES;
const OVERFLOW_GLYPH_COLD_OFFSET: usize = 0x0002_0000;
const OVERFLOW_GLYPH_COLD_STORAGE_SLOTS: usize = 256;
// 상단 bank의 첫 word는 장면 전환이 0으로 만들므로 첫 128바이트를 실제 glyph에
// 할당하지 않는다. 마지막 128바이트는 catalog를 상단 bank로 복제하는 leaf helper다.
const OVERFLOW_GLYPH_COLD_RESERVED_PREFIX_SLOTS: usize = 1;
const OVERFLOW_GLYPH_COLD_CAPACITY: usize =
    OVERFLOW_GLYPH_COLD_STORAGE_SLOTS - OVERFLOW_GLYPH_COLD_RESERVED_PREFIX_SLOTS - 1;
const OVERFLOW_GLYPH_COLD_ACTIVE_OFFSET: usize =
    OVERFLOW_GLYPH_COLD_OFFSET + OVERFLOW_GLYPH_COLD_RESERVED_PREFIX_SLOTS * OVERFLOW_GLYPH_BYTES;
const OVERFLOW_GLYPH_CACHE_SLOTS: usize = 64;
const OVERFLOW_GLYPH_CACHE_ZONE_C_START: usize = 160;
const OVERFLOW_GLYPH_STRESS_CHARS: usize = 51;
const OVERFLOW_GLYPH_COLD_END: usize =
    OVERFLOW_GLYPH_COLD_OFFSET + OVERFLOW_GLYPH_COLD_STORAGE_SLOTS * OVERFLOW_GLYPH_BYTES;
const OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET: usize = OVERFLOW_GLYPH_COLD_END - OVERFLOW_GLYPH_BYTES;
const OVERFLOW_GLYPH_REPLICA_HELPER_ADDR: u32 =
    VDP2_FONT_BASE_ADDR + OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET as u32;
const OVERFLOW_GLYPH_REPLICA_HELPER_SIZE: usize = OVERFLOW_GLYPH_BYTES;
const OVERFLOW_GLYPH_REPLICA_COPY_LONGS: u32 =
    ((OVERFLOW_GLYPH_COLD_END - OVERFLOW_GLYPH_COLD_OFFSET) / 4) as u32;
const OVERFLOW_GLYPH_REPLICA_HELPER_SENTINEL_OFFSET: usize =
    OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET + OVERFLOW_GLYPH_REPLICA_HELPER_SIZE - 8;
const OVERFLOW_GLYPH_REPLICA_HELPER_SENTINEL_ADDR: u32 =
    VDP2_FONT_BASE_ADDR + OVERFLOW_GLYPH_REPLICA_HELPER_SENTINEL_OFFSET as u32;
const OVERFLOW_GLYPH_RELOCATED_MARKER_ADDR: u32 = VDP2_FONT_BASE_ADDR
    + OVERFLOW_GLYPH_BANK_STRIDE
    + OVERFLOW_GLYPH_REPLICA_HELPER_SENTINEL_OFFSET as u32;
const VDP2_REGISTER_SHADOW_ADDR: u32 = 0x060F_FCC0;
const VDP2_PNCN2_SHADOW_ADDR: u32 = VDP2_REGISTER_SHADOW_ADDR + 0x34;
const VDP2_NBG2_AUX_CHAR_BASE_MASK: u8 = 0x0C;
const VDP2_MPOFN_ADDR: u32 = 0x25F8_003C;
const VDP2_NBG0_LOWER_BITMAP_BANK: i8 = 1;
const PND_WRITER_ADDR: u32 = 0x0600_B800;
const PND_WRITER_LITERAL_ADDRS: [u32; 3] = [0x0600_AF00, 0x0600_B584, 0x0600_B738];

#[derive(Clone, Debug)]
struct OverflowGlyphCacheSpec {
    cold_chars: Vec<char>,
    cache_tile_codes: Vec<u16>,
}

struct OverflowGlyphCacheTable {
    table: text::GlyphTable,
    mappings: Vec<(char, u16)>,
    spec: OverflowGlyphCacheSpec,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MenuSettingCell {
    Char(char),
    Tile(u16),
}

fn menu_setting_visible_cells(
    tokens: &[text::TextToken],
    entry_id: &str,
) -> Result<Vec<MenuSettingCell>> {
    let mut visible = Vec::new();
    for token in tokens {
        match token {
            text::TextToken::Text(run) => {
                visible.extend(run.chars().map(MenuSettingCell::Char));
            }
            text::TextToken::Tile(tile) => visible.push(MenuSettingCell::Tile(*tile)),
            text::TextToken::Ctrl(_) => anyhow::bail!(
                "{entry_id}: 설정 값 본문에 종료자 외 제어코드가 있음"
            ),
            text::TextToken::Newline => {
                anyhow::bail!("{entry_id}: 설정 값 본문에 줄바꿈이 있음")
            }
        }
    }
    Ok(visible)
}

fn menu_setting_visible_tiles(tokens: &[text::TextToken], entry_id: &str) -> Result<usize> {
    Ok(menu_setting_visible_cells(tokens, entry_id)?.len())
}

fn pad_menu_settings_value_fields(patches: &mut [text::PatchEntry]) -> Result<usize> {
    let expected: HashMap<&str, usize> = MENU_SETTINGS_VALUE_LAYOUTS.into_iter().collect();
    let mut found = HashSet::new();
    let mut padded = 0usize;

    for patch in patches.iter_mut() {
        let Some(&target_leading_spaces) = expected.get(patch.entry_id.as_str()) else {
            continue;
        };
        ensure!(
            found.insert(patch.entry_id.as_str()),
            "설정 값 패치 ID 중복: {}",
            patch.entry_id
        );
        ensure!(patch.replacements.is_none(), "{}: 설정 값이 raw 치환임", patch.entry_id);
        ensure!(patch.no_pad, "{}: 설정 값의 원본 정책이 no_pad가 아님", patch.entry_id);
        ensure!(patch.orig_len.is_multiple_of(2), "{}: 원본 길이가 홀수", patch.entry_id);
        ensure!(
            matches!(patch.tokens.last(), Some(text::TextToken::Ctrl(words)) if words == &[0xFF00]),
            "{}: 설정 값이 FF00으로 끝나지 않음",
            patch.entry_id
        );

        let terminal = patch.tokens.pop().unwrap();
        let mut body = std::mem::take(&mut patch.tokens);
        loop {
            let Some(text::TextToken::Text(run)) = body.first_mut() else {
                break;
            };
            let leading_spaces = run.chars().take_while(|&ch| ch == ' ').count();
            if leading_spaces == 0 {
                break;
            }
            let remaining: String = run.chars().skip(leading_spaces).collect();
            if remaining.is_empty() {
                body.remove(0);
            } else {
                *run = remaining;
                break;
            }
        }

        let body_tiles = menu_setting_visible_tiles(&body, &patch.entry_id)?;
        let visible = body_tiles + target_leading_spaces;
        let slot_tiles = patch.orig_len / 2 - 1;
        ensure!(
            visible <= slot_tiles,
            "{}: 설정 값 {}칸이 원본 슬롯 {}칸을 넘음",
            patch.entry_id,
            visible,
            slot_tiles
        );
        let trailing_spaces = slot_tiles - visible;
        if target_leading_spaces > 0 {
            patch.tokens.push(text::TextToken::Text(
                " ".repeat(target_leading_spaces),
            ));
        }
        patch.tokens.extend(body);
        if trailing_spaces > 0 {
            patch
                .tokens
                .push(text::TextToken::Text(" ".repeat(trailing_spaces)));
        }
        patch.tokens.push(terminal);

        // MENU 설정 값은 원문 시작 좌표가 서로 다르므로 generic right-padding에
        // 맡기지 않는다. 번역 JSON에 남은 원문 정렬 공백도 그대로 신뢰하지 않고
        // 필드별 목표 선행 공백과 union 표시 폭을 다시 만들어, 좌우 정렬과 stale
        // PND 제거를 산출물 바이트 자체로 고정한다.
        padded += 1;
    }

    let missing: Vec<_> = expected
        .keys()
        .filter(|entry_id| !found.contains(**entry_id))
        .copied()
        .collect();
    ensure!(missing.is_empty(), "설정 값 패치 ID 누락: {missing:?}");

    let by_id: HashMap<&str, &text::PatchEntry> = patches
        .iter()
        .filter(|patch| expected.contains_key(patch.entry_id.as_str()))
        .map(|patch| (patch.entry_id.as_str(), patch))
        .collect();
    for (wrapper_id, direct_id) in MENU_SETTINGS_VALUE_OVERLAPS {
        let wrapper = by_id[wrapper_id];
        let direct = by_id[direct_id];
        ensure!(
            wrapper.offset + 2 == direct.offset
                && wrapper.orig_len == direct.orig_len + 2,
            "설정 값 overlap 범위 drift: {wrapper_id} / {direct_id}"
        );
        let wrapper_cells = menu_setting_visible_cells(
            &wrapper.tokens[..wrapper.tokens.len() - 1],
            wrapper_id,
        )?;
        let direct_cells = menu_setting_visible_cells(
            &direct.tokens[..direct.tokens.len() - 1],
            direct_id,
        )?;
        ensure!(
            wrapper_cells.first() == Some(&MenuSettingCell::Char(' '))
                && wrapper_cells[1..] == direct_cells,
            "설정 값 overlap 바이트열 drift: {wrapper_id} / {direct_id}"
        );
    }
    Ok(padded)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum SeqGrowthPocTarget {
    Fire,
    Waku,
    WakuKo,
    WakuKoCold,
    StageKo,
    StageKoCold,
    StageKoColdR,
}

#[derive(Clone, Copy, Debug)]
struct SeqChoiceGeometryPoc {
    block_offset: usize,
    original_x: u16,
    expanded_x: u16,
    original_width: u16,
    expanded_width: u16,
    height: u16,
}

const SEQ_CHOICE_VISIBLE_RIGHT: u16 = 0x0140;

#[derive(Clone, Copy, Debug)]
struct SeqGrowthPocSpec {
    file_name: &'static str,
    original_size: u32,
    growth_offset: usize,
    growth_original_len: usize,
    pointer_candidates: usize,
    growth_bytes: usize,
    append_pointer_field: Option<usize>,
    append_text: Option<&'static str>,
    choice_geometry: Option<SeqChoiceGeometryPoc>,
    entry_id: &'static str,
}

const FIRE_GA_GROWTH_POC: SeqGrowthPocSpec = SeqGrowthPocSpec {
    file_name: "FIRE_GA.SEQ",
    original_size: 0x0000_1F30,
    growth_offset: 0x0362,
    growth_original_len: 14,
    pointer_candidates: 235,
    growth_bytes: 2,
    append_pointer_field: None,
    append_text: None,
    choice_geometry: None,
    entry_id: "FIRE_GA_R2_GROWTH",
};

const WAKU_GA_GROWTH_POC: SeqGrowthPocSpec = SeqGrowthPocSpec {
    file_name: "WAKU_GA.SEQ",
    original_size: 0x0000_2550,
    growth_offset: 0x06B2,
    growth_original_len: 14,
    pointer_candidates: 1,
    growth_bytes: 18,
    append_pointer_field: Some(0x0088),
    append_text: None,
    choice_geometry: None,
    entry_id: "WAKU_GA_R3_APPEND_RELOCATION",
};

const WAKU_GA_KO_GROWTH_POC: SeqGrowthPocSpec = SeqGrowthPocSpec {
    append_text: Some("밖으로 나가자!{ctrl:FF00}"),
    entry_id: "WAKU_GA_R3_KO_APPEND_RELOCATION",
    ..WAKU_GA_GROWTH_POC
};

const WAKU_GA_KO_COLD_GROWTH_POC: SeqGrowthPocSpec = SeqGrowthPocSpec {
    growth_bytes: 16,
    append_text: Some("나가고픕니다!{ctrl:FF00}"),
    entry_id: "WAKU_GA_R3_KO_COLD_APPEND_RELOCATION",
    ..WAKU_GA_GROWTH_POC
};

const STAGE_KO_GROWTH_POC: SeqGrowthPocSpec = SeqGrowthPocSpec {
    file_name: "SCENE1A.SEQ",
    original_size: 0x0000_46C0,
    growth_offset: 0x16BA,
    growth_original_len: 12,
    pointer_candidates: 1,
    growth_bytes: 18,
    append_pointer_field: Some(0x1048),
    append_text: Some("밖으로 나가자!{ctrl:FF00}"),
    choice_geometry: Some(SeqChoiceGeometryPoc {
        block_offset: 0x1030,
        original_x: 0x00F0,
        expanded_x: 0x00C0,
        original_width: 0x0060,
        expanded_width: 0x0080,
        height: 0x0030,
    }),
    entry_id: "SCENE1A_STAGE_KO_GEOMETRY_POC",
};

const STAGE_KO_COLD_GROWTH_POC: SeqGrowthPocSpec = SeqGrowthPocSpec {
    growth_bytes: 16,
    append_text: Some("나가고픕니다!{ctrl:FF00}"),
    entry_id: "SCENE1A_STAGE_KO_COLD_GEOMETRY_POC",
    ..STAGE_KO_GROWTH_POC
};

const STAGE_KO_COLD_R_GROWTH_POC: SeqGrowthPocSpec = SeqGrowthPocSpec {
    file_name: "SCENE1R.SEQ",
    original_size: 0x0000_4350,
    growth_offset: 0x16D2,
    growth_original_len: 14,
    append_pointer_field: Some(0x10E8),
    choice_geometry: Some(SeqChoiceGeometryPoc {
        block_offset: 0x10D0,
        original_x: 0x00E0,
        expanded_x: 0x00C0,
        original_width: 0x0070,
        expanded_width: 0x0080,
        height: 0x0030,
    }),
    entry_id: "SCENE1R_STAGE_KO_COLD_GEOMETRY_POC",
    ..STAGE_KO_COLD_GROWTH_POC
};

fn seq_growth_poc_spec(target: SeqGrowthPocTarget) -> &'static SeqGrowthPocSpec {
    match target {
        SeqGrowthPocTarget::Fire => &FIRE_GA_GROWTH_POC,
        SeqGrowthPocTarget::Waku => &WAKU_GA_GROWTH_POC,
        SeqGrowthPocTarget::WakuKo => &WAKU_GA_KO_GROWTH_POC,
        SeqGrowthPocTarget::WakuKoCold => &WAKU_GA_KO_COLD_GROWTH_POC,
        SeqGrowthPocTarget::StageKo => &STAGE_KO_GROWTH_POC,
        SeqGrowthPocTarget::StageKoCold => &STAGE_KO_COLD_GROWTH_POC,
        SeqGrowthPocTarget::StageKoColdR => &STAGE_KO_COLD_R_GROWTH_POC,
    }
}

fn patch_choice_geometry(data: &mut [u8], spec: SeqChoiceGeometryPoc) -> Result<()> {
    ensure!(
        spec.expanded_width > spec.original_width,
        "choice geometry expanded width가 원본보다 크지 않음"
    );
    let width_growth = spec.expanded_width - spec.original_width;
    ensure!(
        width_growth.is_multiple_of(2),
        "choice geometry expanded width 증가량이 홀수임"
    );
    let centered_x = spec
        .original_x
        .checked_sub(width_growth / 2)
        .context("choice geometry 중심 보존 중 x underflow")?;
    let expanded_right_x = SEQ_CHOICE_VISIBLE_RIGHT
        .checked_sub(spec.expanded_width)
        .context("choice geometry expanded width가 viewport를 넘음")?;
    ensure!(
        spec.expanded_x == centered_x.min(expanded_right_x),
        "choice geometry가 중심 보존 후 viewport clamp와 일치하지 않음"
    );
    let viewport_original_x = spec.original_x.min(
        SEQ_CHOICE_VISIBLE_RIGHT
            .checked_sub(spec.original_width)
            .context("choice geometry original width가 viewport를 넘음")?,
    );
    let marker = data
        .get(spec.block_offset..spec.block_offset + 4)
        .context("choice geometry 블록 marker가 파일 범위를 벗어남")?;
    ensure!(
        marker == 0x8402_0032u32.to_be_bytes(),
        "choice geometry 블록 marker 불일치"
    );

    let fields = [
        (0x58, spec.original_x, spec.expanded_x, "x"),
        (0x80, spec.original_width, spec.expanded_width, "첫 width"),
        (0x94, spec.original_width, spec.expanded_width, "둘째 width"),
    ];
    let current_fields = fields
        .iter()
        .map(|(relative, _, _, label)| {
            let offset = spec.block_offset + relative;
            let field = data
                .get(offset..offset + 2)
                .with_context(|| format!("choice geometry {label} 필드가 파일 범위를 벗어남"))?;
            Ok(u16::from_be_bytes(field.try_into().unwrap()))
        })
        .collect::<Result<Vec<_>>>()?;
    let is_original = current_fields
        .iter()
        .zip(fields.iter())
        .all(|(current, (_, original, _, _))| current == original);
    let is_expanded = current_fields
        .iter()
        .zip(fields.iter())
        .all(|(current, (_, _, expanded, _))| current == expanded);
    let is_viewport_adjusted_original = current_fields
        == [
            viewport_original_x,
            spec.original_width,
            spec.original_width,
        ];
    ensure!(
        is_original || is_viewport_adjusted_original || is_expanded,
        "choice geometry가 원본/viewport 조정/확장 어느 상태와도 일치하지 않음: current={current_fields:?}"
    );

    for (relative, _, replacement, label) in fields {
        let offset = spec.block_offset + relative;
        let field = data
            .get_mut(offset..offset + 2)
            .with_context(|| format!("choice geometry {label} 필드가 파일 범위를 벗어남"))?;
        field.copy_from_slice(&replacement.to_be_bytes());
    }

    for relative in [0x82, 0x96] {
        let offset = spec.block_offset + relative;
        let field = data
            .get(offset..offset + 2)
            .context("choice geometry height 필드가 파일 범위를 벗어남")?;
        let current = u16::from_be_bytes(field.try_into().unwrap());
        ensure!(
            current == spec.height,
            "choice geometry height 불일치: expected 0x{:04X}, got 0x{current:04X}",
            spec.height,
        );
    }
    Ok(())
}

fn patch_font16b_runtime_size(bin_data: &mut [u8], new_size: u32) -> Result<()> {
    let file_offset = (FONT16B_RECORD_SIZE_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
    let field = bin_data
        .get_mut(file_offset..file_offset + 4)
        .context("0WAKUPUY.BIN의 FONT16B.CEL 크기 필드가 범위를 벗어남")?;
    let current = u32::from_be_bytes(field.try_into().unwrap());
    if current != FONT16B_ORIGINAL_SIZE && current != new_size {
        anyhow::bail!(
            "FONT16B.CEL 런타임 크기 필드 불일치: expected 0x{FONT16B_ORIGINAL_SIZE:08X}, got 0x{current:08X}"
        );
    }
    field.copy_from_slice(&new_size.to_be_bytes());
    Ok(())
}

fn find_main_file_record_size_field(bin_data: &[u8], file_name: &str) -> Result<(usize, u32)> {
    let mut needle = file_name.as_bytes().to_vec();
    needle.push(0);
    let name_offsets: Vec<_> = bin_data
        .windows(needle.len())
        .enumerate()
        .filter_map(|(offset, bytes)| (bytes == needle).then_some(offset))
        .collect();
    ensure!(
        name_offsets.len() == 1,
        "{file_name} 문자열 위치가 정확히 하나가 아님: {}개",
        name_offsets.len()
    );
    let name_pointer = MAIN_BIN_LOAD_ADDR
        .checked_add(u32::try_from(name_offsets[0]).context("파일명 offset u32 변환 실패")?)
        .context("파일명 RAM 주소 overflow")?;
    let table_offset = (MAIN_FILE_RECORD_TABLE_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
    ensure!(
        table_offset <= bin_data.len(),
        "메인 파일 레코드 테이블이 바이너리 범위를 벗어남"
    );

    let mut matches = Vec::new();
    for (index, record) in bin_data[table_offset..]
        .chunks_exact(MAIN_FILE_RECORD_SIZE)
        .enumerate()
    {
        let current_name_pointer = u32::from_be_bytes(
            record[MAIN_FILE_RECORD_NAME_POINTER_OFFSET..MAIN_FILE_RECORD_NAME_POINTER_OFFSET + 4]
                .try_into()
                .unwrap(),
        );
        if current_name_pointer != name_pointer {
            continue;
        }
        let field_offset = table_offset
            + index * MAIN_FILE_RECORD_SIZE
            + MAIN_FILE_RECORD_DECOMPRESSED_SIZE_OFFSET;
        let current_size =
            u32::from_be_bytes(bin_data[field_offset..field_offset + 4].try_into().unwrap());
        matches.push((field_offset, current_size));
    }
    ensure!(
        matches.len() == 1,
        "{file_name}의 28바이트 파일 레코드가 정확히 하나가 아님: {}개",
        matches.len()
    );
    Ok(matches[0])
}

fn patch_seq_runtime_size_by_name(
    bin_data: &mut [u8],
    file_name: &str,
    original_size: u32,
    new_size: u32,
) -> Result<()> {
    ensure!(
        new_size > original_size,
        "{file_name} appendix 크기가 원본보다 크지 않음"
    );
    let (field_offset, current_size) = find_main_file_record_size_field(bin_data, file_name)?;
    ensure!(
        current_size == original_size || current_size == new_size,
        "{file_name} 런타임 크기 필드 불일치: expected 0x{original_size:08X}, got 0x{current_size:08X}"
    );
    bin_data[field_offset..field_offset + 4].copy_from_slice(&new_size.to_be_bytes());
    Ok(())
}

fn binary_text_entry_index(entry_id: &str) -> Result<usize> {
    let suffix = entry_id
        .strip_prefix("BIN_STR_E")
        .with_context(|| format!("바이너리 문자열 엔트리 ID 형식 불일치: {entry_id}"))?;
    let index = suffix
        .parse::<usize>()
        .with_context(|| format!("바이너리 문자열 엔트리 번호 파싱 실패: {entry_id}"))?;
    ensure!(
        index < BINARY_TEXT_ENTRY_COUNT,
        "바이너리 문자열 엔트리 번호 범위 초과: {entry_id}"
    );
    Ok(index)
}

fn patch_binary_text_table(
    bin_data: &mut [u8],
    patches: &[text::PatchEntry],
    table: &text::GlyphTable,
) -> Result<usize> {
    let stride_offset =
        (BINARY_TEXT_STRIDE_INSTRUCTION_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
    let stride_instruction = bin_data
        .get(stride_offset..stride_offset + 2)
        .context("바이너리 문자열 stride 명령이 파일 범위를 벗어남")?;
    ensure!(
        stride_instruction == [0xE1, BINARY_TEXT_ENTRY_SIZE as u8],
        "바이너리 문자열 stride 명령 불일치: expected E1 {:02X}, got {:02X?}",
        BINARY_TEXT_ENTRY_SIZE,
        stride_instruction,
    );

    let literal_offset = (BINARY_TEXT_TABLE_LITERAL_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
    let literal = bin_data
        .get(literal_offset..literal_offset + 4)
        .context("바이너리 문자열 base literal이 파일 범위를 벗어남")?;
    ensure!(
        literal == BINARY_TEXT_TABLE_ADDR.to_be_bytes(),
        "바이너리 문자열 base literal 불일치: expected 0x{BINARY_TEXT_TABLE_ADDR:08X}, got {:02X?}",
        literal,
    );

    let mut indexed = patches
        .iter()
        .map(|patch| Ok((binary_text_entry_index(&patch.entry_id)?, patch)))
        .collect::<Result<Vec<_>>>()?;
    indexed.sort_by_key(|(index, _)| *index);
    for pair in indexed.windows(2) {
        ensure!(
            pair[0].0 != pair[1].0,
            "바이너리 문자열 엔트리 번호 중복: {} / {}",
            pair[0].1.entry_id,
            pair[1].1.entry_id,
        );
    }

    for (index, patch) in &indexed {
        let runtime_addr = BINARY_TEXT_TABLE_ADDR + (*index * BINARY_TEXT_ENTRY_SIZE) as u32;
        let runtime_offset = (runtime_addr - MAIN_BIN_LOAD_ADDR) as usize;
        let cell = bin_data
            .get_mut(runtime_offset..runtime_offset + BINARY_TEXT_ENTRY_SIZE)
            .with_context(|| {
                format!(
                    "{} 런타임 셀 0x{runtime_addr:08X}이 파일 범위를 벗어남",
                    patch.entry_id
                )
            })?;

        let declared_end = patch.offset + patch.orig_len;
        ensure!(
            patch.offset <= runtime_addr as usize && (runtime_addr as usize) < declared_end,
            "{} scanner 구간이 런타임 시작점 0x{runtime_addr:08X}을 포함하지 않음",
            patch.entry_id,
        );
        ensure!(
            cell[..2] != [0x00, 0x00],
            "{} 런타임 시작점 0x{runtime_addr:08X}이 원문 첫 글자가 아님",
            patch.entry_id,
        );
        let original_end = cell
            .chunks_exact(2)
            .position(|word| word == [0xFF, 0x00])
            .map(|word_index| (word_index + 1) * 2)
            .with_context(|| {
                format!(
                    "{} 런타임 셀 0x{runtime_addr:08X}에 FF00 종료가 없음",
                    patch.entry_id
                )
            })?;
        ensure!(
            cell[original_end..].iter().all(|&byte| byte == 0),
            "{} 런타임 셀의 FF00 뒤가 0 패딩이 아님",
            patch.entry_id,
        );

        let encoded = text::encode_tokens(&patch.tokens, table)
            .with_context(|| format!("{} 타일코드 인코딩 실패", patch.entry_id))?;
        ensure!(
            encoded.len() <= BINARY_TEXT_ENTRY_SIZE,
            "{} 인코딩 {}B > 런타임 셀 {}B",
            patch.entry_id,
            encoded.len(),
            BINARY_TEXT_ENTRY_SIZE,
        );
        ensure!(
            encoded.ends_with(&0xFF00u16.to_be_bytes()),
            "{} 바이너리 문자열이 FF00으로 끝나지 않음",
            patch.entry_id,
        );

        cell.fill(0);
        cell[..encoded.len()].copy_from_slice(&encoded);
    }

    Ok(indexed.len())
}

fn build_seq_growth_poc(
    seq_data: &[u8],
    table: &text::GlyphTable,
    spec: &SeqGrowthPocSpec,
) -> Result<(Vec<u8>, text::SeqRelocationReport)> {
    let end = spec.growth_offset + spec.growth_original_len;
    let entry = seq_data
        .get(spec.growth_offset..end)
        .with_context(|| format!("{} 성장 PoC 엔트리가 파일 범위를 벗어남", spec.file_name))?;
    ensure!(
        entry.ends_with(&0xFF00u16.to_be_bytes()),
        "{} 성장 PoC 엔트리가 FF00으로 끝나지 않음",
        spec.file_name,
    );
    ensure!(
        entry[..entry.len() - 2]
            .chunks_exact(2)
            .all(|word| u16::from_be_bytes(word.try_into().unwrap()) < 0xFF00),
        "{} 성장 PoC 엔트리 본문에 예상하지 않은 제어 코드가 있음",
        spec.file_name,
    );

    if let Some(pointer_field) = spec.append_pointer_field {
        let tokens = if let Some(append_text) = spec.append_text {
            text::parse_ko_tokens(append_text)
                .with_context(|| format!("{} append 진단 번역 파싱 실패", spec.file_name))?
        } else {
            let mut tokens: Vec<text::TextToken> = entry[..entry.len() - 2]
                .chunks_exact(2)
                .map(|word| text::TextToken::Tile(u16::from_be_bytes(word.try_into().unwrap())))
                .collect();
            tokens.insert(0, text::TextToken::Tile(0x0080));
            tokens.insert(0, text::TextToken::Tile(0x0080));
            tokens.push(text::TextToken::Ctrl(vec![0xFF00]));
            tokens
        };
        ensure!(
            tokens.last() == Some(&text::TextToken::Ctrl(vec![0xFF00])),
            "{} append 엔트리가 FF00으로 끝나지 않음",
            spec.file_name,
        );
        let encoded = text::encode_tokens(&tokens, table)
            .with_context(|| format!("{} append 엔트리 인코딩 실패", spec.file_name))?;
        ensure!(
            pointer_field + 4 <= seq_data.len(),
            "{} append 포인터 필드가 파일 범위를 벗어남",
            spec.file_name,
        );
        let original_target = 0x0020_9000u32 + spec.growth_offset as u32;
        let current = u32::from_be_bytes(
            seq_data[pointer_field..pointer_field + 4]
                .try_into()
                .unwrap(),
        );
        ensure!(
            current == original_target,
            "{} append 포인터 불일치: expected 0x{original_target:08X}, got 0x{current:08X}",
            spec.file_name,
        );

        let relocated_target_offset = seq_data.len();
        let relocated_target = 0x0020_9000u32 + relocated_target_offset as u32;
        let mut patched = seq_data.to_vec();
        patched.extend_from_slice(&encoded);
        patched[pointer_field..pointer_field + 4].copy_from_slice(&relocated_target.to_be_bytes());
        if let Some(geometry) = spec.choice_geometry {
            patch_choice_geometry(&mut patched, geometry)
                .with_context(|| format!("{} choice geometry 패치 실패", spec.file_name))?;
        }
        let report = text::SeqRelocationReport {
            original_size: seq_data.len(),
            relocated_size: patched.len(),
            pointer_candidates: 1,
            pointer_fields_moved: 0,
            pointer_values_changed: 1,
            relocations: vec![text::SeqPointerRelocation {
                original_field_offset: pointer_field,
                relocated_field_offset: pointer_field,
                original_target_offset: spec.growth_offset,
                relocated_target_offset,
                field_shift: 0,
                target_shift: relocated_target_offset as isize - spec.growth_offset as isize,
            }],
        };
        ensure!(
            patched.len() == seq_data.len() + spec.growth_bytes,
            "{} append 성장량 불일치",
            spec.file_name,
        );
        return Ok((patched, report));
    }

    let mut tokens: Vec<text::TextToken> = entry[..entry.len() - 2]
        .chunks_exact(2)
        .map(|word| text::TextToken::Tile(u16::from_be_bytes(word.try_into().unwrap())))
        .collect();
    tokens.push(text::TextToken::Tile(0x0080));
    tokens.push(text::TextToken::Ctrl(vec![0xFF00]));
    let patch = text::PatchEntry {
        offset: spec.growth_offset,
        orig_len: spec.growth_original_len,
        tokens,
        entry_id: spec.entry_id.to_string(),
        replacements: None,
        no_pad: false,
        preserve_full: false,
    };
    let (patched, warnings, report) =
        text::apply_seq_patches_choice_block_audited(seq_data, &[patch], table, 0x0020_9000)?;
    ensure!(
        warnings.is_empty(),
        "{} 성장 PoC에서 경고 발생",
        spec.file_name
    );
    ensure!(
        patched.len() == seq_data.len() + spec.growth_bytes,
        "{} 성장량 불일치: expected +{}, got +{}",
        spec.file_name,
        spec.growth_bytes,
        patched.len() - seq_data.len(),
    );
    ensure!(
        report.pointer_candidates == spec.pointer_candidates,
        "{} 포인터 후보 수 drift: expected {}, got {}",
        spec.file_name,
        spec.pointer_candidates,
        report.pointer_candidates,
    );
    Ok((patched, report))
}

#[derive(Debug, Default)]
struct SeqGrowthBaseTranslationReport {
    appended_entries: usize,
    unique_appended_strings: usize,
    appended_bytes: usize,
    redirected_pointer_fields: usize,
    expanded_choice_blocks: usize,
}

/// 성장 진단은 대상 한 엔트리만 바꾸며, 같은 SEQ 파일의 나머지 승인 번역을
/// 먼저 정규 패처로 적용한다. 진단 분기가 파일 전체 번역을 우회하면 형제 선택지가
/// JP 타일코드로 되돌아가므로 대상 offset 하나만 정규 패치 집합에서 제외한다.
fn build_seq_growth_poc_on_translated_base(
    seq_data: &[u8],
    patches: &[text::PatchEntry],
    table: &text::GlyphTable,
    spec: &SeqGrowthPocSpec,
) -> Result<(
    Vec<u8>,
    Vec<String>,
    text::SeqRelocationReport,
    SeqGrowthBaseTranslationReport,
)> {
    let target_patches: Vec<&text::PatchEntry> = patches
        .iter()
        .filter(|patch| patch.offset == spec.growth_offset)
        .collect();
    ensure!(
        target_patches.len() == 1,
        "{} 성장 진단 대상 offset 0x{:X}의 번역 엔트리 수 불일치: {}",
        spec.file_name,
        spec.growth_offset,
        target_patches.len(),
    );
    ensure!(
        target_patches[0].orig_len == spec.growth_original_len,
        "{} 성장 진단 대상 길이 drift: expected {}, got {}",
        spec.file_name,
        spec.growth_original_len,
        target_patches[0].orig_len,
    );
    let base_patches: Vec<text::PatchEntry> = patches
        .iter()
        .filter(|patch| patch.offset != spec.growth_offset)
        .cloned()
        .collect();

    let (translated_base, warnings, base_report) =
        if spec.file_name.ends_with("_GA.SEQ")
            || spec.file_name.ends_with("_GR.SEQ")
            || spec.file_name.ends_with("_GS.SEQ")
        {
            let (patched, warnings, report) = text::apply_seq_patches_choice_append(
                seq_data,
                &base_patches,
                table,
                0x0020_9000,
            )
            .with_context(|| format!("{} 성장 진단 기반 번역 패치 실패", spec.file_name))?;
            (
                patched,
                warnings,
                SeqGrowthBaseTranslationReport {
                    appended_entries: report.appended_entries,
                    unique_appended_strings: report.appended_entries,
                    appended_bytes: report.appended_bytes,
                    redirected_pointer_fields: report.redirected_pointer_fields,
                    expanded_choice_blocks: report.expanded_choice_blocks,
                },
            )
        } else if spec.file_name.starts_with("SCENE") {
            let (patched, warnings, report) = text::apply_seq_patches_explicit_text_append(
                seq_data,
                &base_patches,
                table,
                0x0020_9000,
            )
            .with_context(|| format!("{} 성장 진단 기반 번역 패치 실패", spec.file_name))?;
            (
                patched,
                warnings,
                SeqGrowthBaseTranslationReport {
                    appended_entries: report.appended_entries,
                    unique_appended_strings: report.unique_appended_strings,
                    appended_bytes: report.appended_bytes,
                    redirected_pointer_fields: report.redirected_pointer_fields,
                    expanded_choice_blocks: report.expanded_choice_blocks,
                },
            )
        } else {
            anyhow::bail!(
                "{} 성장 진단에 대응하는 정규 SEQ 패처가 없음",
                spec.file_name
            );
        };

    let (patched, growth_report) = build_seq_growth_poc(&translated_base, table, spec)?;
    ensure!(
        patched.len() == translated_base.len() + spec.growth_bytes,
        "{} 성장 진단 최종 크기 불일치",
        spec.file_name,
    );
    Ok((patched, warnings, growth_report, base_report))
}

fn build_overflow_glyph_cache_table(
    base_table: &text::GlyphTable,
    korean_freq: &HashMap<char, usize>,
) -> Result<OverflowGlyphCacheTable> {
    let max_slots = korean::RECLAIMABLE_SLOTS.len() + korean::ZONE_B_16X16_SLOTS.len();
    let hot_capacity = max_slots - OVERFLOW_GLYPH_CACHE_SLOTS;
    let total_capacity = hot_capacity + OVERFLOW_GLYPH_COLD_CAPACITY;
    ensure!(
        korean_freq.len() > hot_capacity,
        "overflow glyph cache는 hot 용량 {hot_capacity}자를 넘는 코퍼스가 필요함"
    );
    ensure!(
        korean_freq.len() <= total_capacity,
        "overflow glyph 수용량 초과: 필요 {} / 용량 {total_capacity}",
        korean_freq.len(),
    );

    let mut sorted: Vec<(char, usize)> = korean_freq.iter().map(|(&ch, &f)| (ch, f)).collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let cold_chars: Vec<char> = sorted
        .iter()
        .skip(hot_capacity)
        .map(|&(ch, _)| ch)
        .collect();
    let hot_tile_codes = overflow_glyph_hot_tile_codes()?;
    let mut table = base_table.clone();
    let mappings: Vec<(char, u16)> = sorted
        .iter()
        .take(hot_capacity)
        .zip(hot_tile_codes)
        .map(|(&(ch, _), tile_code)| {
            table.add_mapping(tile_code, ch);
            (ch, tile_code)
        })
        .collect();
    ensure!(mappings.len() == hot_capacity, "overflow hot 할당 수 drift");

    let cache_tile_codes = overflow_glyph_cache_tile_codes()?;
    for (index, &ch) in cold_chars.iter().enumerate() {
        table.add_mapping(OVERFLOW_GLYPH_VIRTUAL_CODE + index as u16, ch);
    }

    Ok(OverflowGlyphCacheTable {
        table,
        mappings,
        spec: OverflowGlyphCacheSpec {
            cold_chars,
            cache_tile_codes,
        },
    })
}

fn overflow_glyph_cache_tile_codes() -> Result<Vec<u16>> {
    ensure!(
        OVERFLOW_GLYPH_CACHE_ZONE_C_START.is_multiple_of(korean::GLYPHS_PER_BLOCK),
        "overflow cache 시작 슬롯이 Zone C 블록 경계가 아님"
    );
    let cache_slots = OVERFLOW_GLYPH_CACHE_ZONE_C_START
        ..OVERFLOW_GLYPH_CACHE_ZONE_C_START + OVERFLOW_GLYPH_CACHE_SLOTS;
    ensure!(
        cache_slots
            .clone()
            .all(|slot| korean::RECLAIMABLE_SLOTS.contains(&slot)),
        "overflow cache Zone C 범위에 보존 슬롯이 섞임"
    );
    Ok(cache_slots.map(korean::zone_c_tile_code).collect())
}

fn overflow_glyph_hot_tile_codes() -> Result<Vec<u16>> {
    let cache_end = OVERFLOW_GLYPH_CACHE_ZONE_C_START + OVERFLOW_GLYPH_CACHE_SLOTS;
    let tile_codes: Vec<u16> = korean::RECLAIMABLE_SLOTS
        .iter()
        .copied()
        .filter(|slot| !(OVERFLOW_GLYPH_CACHE_ZONE_C_START..cache_end).contains(slot))
        .map(korean::zone_c_tile_code)
        .chain(
            korean::ZONE_B_16X16_SLOTS
                .iter()
                .map(|&(tile_code, _)| tile_code),
        )
        .collect();
    let expected = korean::RECLAIMABLE_SLOTS.len() + korean::ZONE_B_16X16_SLOTS.len()
        - OVERFLOW_GLYPH_CACHE_SLOTS;
    ensure!(
        tile_codes.len() == expected,
        "overflow hot 물리 슬롯 수 drift: expected {expected}, got {}",
        tile_codes.len()
    );
    Ok(tile_codes)
}

fn overflow_glyph_catalog_chars(spec: &OverflowGlyphCacheSpec) -> Vec<char> {
    let mut chars = Vec::with_capacity(OVERFLOW_GLYPH_COLD_STORAGE_SLOTS);
    let cold_set: HashSet<char> = spec.cold_chars.iter().copied().collect();
    let reserved = (0xAC00..=0xD7A3)
        .filter_map(char::from_u32)
        .find(|ch| !cold_set.contains(ch))
        .expect("예약 catalog 슬롯용 한글 음절");
    chars.push(reserved);
    chars.extend(spec.cold_chars.iter().copied());
    let mut unique: HashSet<char> = chars.iter().copied().collect();
    for codepoint in 0xAC00..=0xD7A3 {
        let ch = char::from_u32(codepoint).expect("한글 음절 Unicode 범위");
        if unique.insert(ch) {
            chars.push(ch);
        }
        if chars.len() == OVERFLOW_GLYPH_COLD_STORAGE_SLOTS {
            break;
        }
    }
    chars
}

fn install_overflow_glyph_cold_catalog(
    font16b: &mut Vec<u8>,
    catalog: &[(char, [u8; OVERFLOW_GLYPH_BYTES])],
) -> Result<()> {
    ensure!(
        catalog.len() == OVERFLOW_GLYPH_COLD_STORAGE_SLOTS,
        "overflow glyph cold catalog 크기 불일치: expected {}, got {}",
        OVERFLOW_GLYPH_COLD_STORAGE_SLOTS,
        catalog.len(),
    );
    let unique: HashSet<char> = catalog.iter().map(|(ch, _)| *ch).collect();
    ensure!(
        unique.len() == catalog.len(),
        "overflow glyph cold catalog에 중복 문자가 있음"
    );
    ensure!(
        font16b.len() <= OVERFLOW_GLYPH_COLD_OFFSET,
        "FONT16B.CEL이 overflow cold storage 시작을 침범함: 0x{:X}",
        font16b.len(),
    );

    font16b.resize(OVERFLOW_GLYPH_COLD_END, 0);
    for (index, (_, bitmap)) in catalog.iter().enumerate() {
        let start = OVERFLOW_GLYPH_COLD_OFFSET + index * OVERFLOW_GLYPH_BYTES;
        font16b[start..start + OVERFLOW_GLYPH_BYTES].copy_from_slice(bitmap);
    }
    Ok(())
}

fn install_overflow_glyph_wrapper(font16b: &mut [u8], spec: &OverflowGlyphCacheSpec) -> Result<()> {
    ensure!(
        OVERFLOW_GLYPH_WRAPPER_SIZE <= OVERFLOW_GLYPH_WRAPPER_STORAGE_SIZE,
        "overflow glyph wrapper가 FONT16B 정렬 패딩을 초과함"
    );
    let storage_end = OVERFLOW_GLYPH_WRAPPER_OFFSET + OVERFLOW_GLYPH_WRAPPER_STORAGE_SIZE;
    let storage = font16b
        .get_mut(OVERFLOW_GLYPH_WRAPPER_OFFSET..storage_end)
        .context("overflow glyph wrapper 저장소가 FONT16B.CEL 범위를 벗어남")?;
    ensure!(
        storage.iter().all(|&byte| byte == 0),
        "overflow glyph wrapper용 FONT16B 정렬 패딩에 비영 바이트가 있음"
    );

    let wrapper = build_overflow_glyph_wrapper(spec)?;
    let marker_start = OVERFLOW_GLYPH_BANK_MARKER_OFFSET - OVERFLOW_GLYPH_WRAPPER_OFFSET;
    let marker_end = marker_start + OVERFLOW_GLYPH_BANK_MARKER_WORDS.len() * 4;
    ensure!(
        wrapper.len() <= marker_start && marker_end <= storage.len(),
        "overflow glyph bank marker가 wrapper/storage와 충돌함"
    );
    storage[..wrapper.len()].copy_from_slice(&wrapper);
    for (index, word) in OVERFLOW_GLYPH_BANK_MARKER_WORDS.iter().enumerate() {
        let start = marker_start + index * 4;
        storage[start..start + 4].copy_from_slice(&word.to_be_bytes());
    }
    Ok(())
}

fn build_overflow_glyph_replica_helper() -> Result<Vec<u8>> {
    const MPOFN_ADDR_LITERAL: usize = 0;
    const SOURCE_BASE_LITERAL: usize = 1;
    const RELOCATED_SOURCE_BASE_LITERAL: usize = 2;
    const COPY_SIZE_LITERAL: usize = 3;
    const MEMCPY_LITERAL: usize = 4;
    const BANK_MARKER_ADDR_LITERAL: usize = 5;
    const BANK_MARKER_WORD0_LITERAL: usize = 6;
    const BANK_MARKER_WORD1_LITERAL: usize = 7;
    const LITERAL_COUNT: usize = 8;

    let mut instructions = vec![
        Sh2::StsLPr { rn: Reg::SP },
        Sh2::MovLPcRel { disp: 0, rn: Reg::R3 },
        Sh2::MovWLoad {
            rm: Reg::R3,
            rn: Reg::R0,
        },
        Sh2::AndImm { imm: 0x07 },
        Sh2::CmpEqImm {
            imm: VDP2_NBG0_LOWER_BITMAP_BANK,
        },
        Sh2::Bf { disp: 0 },
        Sh2::MovLPcRel { disp: 0, rn: Reg::R5 },
        Sh2::MovLPcRel { disp: 0, rn: Reg::R4 },
        Sh2::MovLPcRel { disp: 0, rn: Reg::R6 },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::Jsr { rm: Reg::R0 },
        Sh2::Nop,
        Sh2::MovLPcRel { disp: 0, rn: Reg::R3 },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::MovLStore {
            rm: Reg::R0,
            rn: Reg::R3,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::MovLDispStore {
            disp: 1,
            rm: Reg::R0,
            rn: Reg::R3,
        },
        // 호출자는 T=1일 때만 상단 replica를 source로 선택한다.
        // MPOFN 조건이 맞지 않아 위 BF로 빠진 경로는 CMP/EQ의 T=0을 유지한다.
        Sh2::SetT,
        Sh2::LdsLPr { rm: Reg::SP },
        Sh2::Rts,
        Sh2::Nop,
    ];
    let return_index = 18usize;
    instructions[5] = Sh2::Bf {
        disp: branch_disp8(
            OVERFLOW_GLYPH_REPLICA_HELPER_ADDR + 5 * 2,
            OVERFLOW_GLYPH_REPLICA_HELPER_ADDR + (return_index * 2) as u32,
        )?,
    };

    let code_size = instructions.len() * 2;
    let literal_offset = code_size.next_multiple_of(4);
    let literals = [
        VDP2_MPOFN_ADDR,
        VDP2_FONT_BASE_ADDR + OVERFLOW_GLYPH_COLD_OFFSET as u32,
        VDP2_FONT_BASE_ADDR
            + OVERFLOW_GLYPH_BANK_STRIDE
            + OVERFLOW_GLYPH_COLD_OFFSET as u32,
        OVERFLOW_GLYPH_REPLICA_COPY_LONGS,
        MEMCPY_ADDR,
        OVERFLOW_GLYPH_RELOCATED_MARKER_ADDR,
        OVERFLOW_GLYPH_BANK_MARKER_WORDS[0],
        OVERFLOW_GLYPH_BANK_MARKER_WORDS[1],
    ];
    ensure!(literals.len() == LITERAL_COUNT, "replica helper literal 수 drift");
    let fixups = [
        (1usize, Reg::R3, MPOFN_ADDR_LITERAL),
        (6, Reg::R5, SOURCE_BASE_LITERAL),
        (7, Reg::R4, RELOCATED_SOURCE_BASE_LITERAL),
        (8, Reg::R6, COPY_SIZE_LITERAL),
        (9, Reg::R0, MEMCPY_LITERAL),
        (12, Reg::R3, BANK_MARKER_ADDR_LITERAL),
        (13, Reg::R0, BANK_MARKER_WORD0_LITERAL),
        (15, Reg::R0, BANK_MARKER_WORD1_LITERAL),
    ];
    let mut literal_references = Vec::with_capacity(fixups.len());
    for (word_index, register, literal_index) in fixups {
        let instruction_addr = OVERFLOW_GLYPH_REPLICA_HELPER_ADDR + (word_index * 2) as u32;
        let literal_addr = OVERFLOW_GLYPH_REPLICA_HELPER_ADDR
            + literal_offset as u32
            + (literal_index * 4) as u32;
        instructions[word_index] = Sh2::MovLPcRel {
            disp: mov_l_pc_disp(instruction_addr, literal_addr)?,
            rn: register,
        };
        literal_references.push((word_index, literal_addr));
    }

    let mut code = encode_verified_sh2_program(
        "overflow replica helper",
        OVERFLOW_GLYPH_REPLICA_HELPER_ADDR,
        &instructions,
        &literal_references,
    )?;
    code.resize(literal_offset, 0);
    for literal in literals {
        code.extend_from_slice(&literal.to_be_bytes());
    }
    ensure!(
        code.len() <= OVERFLOW_GLYPH_REPLICA_HELPER_SIZE - 8,
        "overflow replica helper가 128바이트 저장소를 초과함"
    );
    code.resize(OVERFLOW_GLYPH_REPLICA_HELPER_SIZE - 8, 0);
    for word in OVERFLOW_GLYPH_BANK_MARKER_WORDS {
        code.extend_from_slice(&word.to_be_bytes());
    }
    Ok(code)
}

fn install_overflow_glyph_replica_helper(
    font16b: &mut [u8],
    spec: &OverflowGlyphCacheSpec,
) -> Result<()> {
    ensure!(
        spec.cold_chars.len() <= OVERFLOW_GLYPH_COLD_CAPACITY,
        "replica helper가 실제 cold glyph를 침범함: {} / {}",
        spec.cold_chars.len(),
        OVERFLOW_GLYPH_COLD_CAPACITY,
    );
    let storage = font16b
        .get_mut(OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET..OVERFLOW_GLYPH_COLD_END)
        .context("overflow replica helper 저장소가 FONT16B.CEL 범위를 벗어남")?;
    let helper = build_overflow_glyph_replica_helper()?;
    ensure!(helper.len() == storage.len(), "overflow replica helper 크기 drift");
    storage.copy_from_slice(&helper);
    Ok(())
}

fn menu_external_continuation_target(spec: &OverflowGlyphCacheSpec) -> Result<u32> {
    ensure!(
        spec.cold_chars.len() <= OVERFLOW_GLYPH_COLD_CAPACITY,
        "MENU 외부 continuation 시작점이 cold glyph 용량을 벗어남: {} / {}",
        spec.cold_chars.len(),
        OVERFLOW_GLYPH_COLD_CAPACITY,
    );
    let offset = OVERFLOW_GLYPH_COLD_ACTIVE_OFFSET
        .checked_add(spec.cold_chars.len() * OVERFLOW_GLYPH_BYTES)
        .context("MENU 외부 continuation FONT16B offset overflow")?;
    ensure!(
        offset <= OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET,
        "MENU 외부 continuation 시작점이 replica helper를 침범함"
    );
    VDP2_FONT_BASE_ADDR
        .checked_add(u32::try_from(offset).context("MENU 외부 continuation offset u32 변환 실패")?)
        .context("MENU 외부 continuation VDP2 주소 overflow")
}

fn install_menu_external_continuation(
    font16b: &mut [u8],
    spec: &OverflowGlyphCacheSpec,
    plan: &text::SeqMenuExternalContinuation,
) -> Result<usize> {
    let expected_target = menu_external_continuation_target(spec)?;
    ensure!(
        plan.target_address == expected_target,
        "MENU 외부 continuation target drift: expected 0x{expected_target:08X}, got 0x{:08X}",
        plan.target_address,
    );
    ensure!(
        !plan.bytes.is_empty() && plan.bytes.len().is_multiple_of(2),
        "MENU 외부 continuation payload는 비어 있지 않은 2바이트 정렬 데이터여야 함"
    );
    let reserved_slots = plan.bytes.len().div_ceil(OVERFLOW_GLYPH_BYTES);
    ensure!(
        spec.cold_chars.len() + reserved_slots <= OVERFLOW_GLYPH_COLD_CAPACITY,
        "MENU 외부 continuation이 cold catalog 여유를 초과함: cold {} + text {} slots > {}",
        spec.cold_chars.len(),
        reserved_slots,
        OVERFLOW_GLYPH_COLD_CAPACITY,
    );
    let start = usize::try_from(plan.target_address - VDP2_FONT_BASE_ADDR)
        .context("MENU 외부 continuation target usize 변환 실패")?;
    let reserved_end = start
        .checked_add(reserved_slots * OVERFLOW_GLYPH_BYTES)
        .context("MENU 외부 continuation 예약 범위 overflow")?;
    ensure!(
        reserved_end <= OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET,
        "MENU 외부 continuation이 replica helper를 침범함: 0x{reserved_end:X} > 0x{OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET:X}"
    );
    let storage = font16b
        .get_mut(start..reserved_end)
        .context("MENU 외부 continuation 저장소가 FONT16B.CEL 범위를 벗어남")?;
    storage.fill(0);
    storage[..plan.bytes.len()].copy_from_slice(&plan.bytes);
    Ok(reserved_slots)
}

fn build_menu_ff01_bank_wrapper(
    plan: &text::SeqMenuExternalContinuation,
) -> Result<Vec<u8>> {
    const GLOBAL_ADDR_LITERAL: usize = 0;
    const LOWER_START_LITERAL: usize = 1;
    const LOWER_END_LITERAL: usize = 2;
    const MARKER_ADDR_LITERAL: usize = 3;
    const MARKER_WORD0_LITERAL: usize = 4;
    const MARKER_WORD1_LITERAL: usize = 5;
    const BANK_STRIDE_LITERAL: usize = 6;

    let lower_end = plan
        .target_address
        .checked_add(
            u32::try_from(plan.bytes.len())
                .context("MENU 외부 continuation 크기 u32 변환 실패")?,
        )
        .context("MENU 외부 continuation 끝 주소 overflow")?;
    let mut instructions = vec![
        // 원본 FF01 handler가 보존하던 R14에 더해 임시 R0도 보존한다.
        Sh2::MovLStorePreDec {
            rm: Reg::R0,
            rn: Reg::SP,
        },
        Sh2::MovLStorePreDec {
            rm: Reg::R14,
            rn: Reg::SP,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::MovLLoad {
            rm: Reg::R3,
            rn: Reg::R1,
        },
        Sh2::MovReg {
            rm: Reg::SP,
            rn: Reg::R14,
        },
        Sh2::MovWLoadPostInc {
            rm: Reg::R1,
            rn: Reg::R2,
        },
        Sh2::MovWLoad {
            rm: Reg::R1,
            rn: Reg::R1,
        },
        Sh2::Shll16 { rn: Reg::R2 },
        Sh2::ExtuW {
            rm: Reg::R1,
            rn: Reg::R1,
        },
        Sh2::Add {
            rm: Reg::R1,
            rn: Reg::R2,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R1,
        },
        Sh2::CmpHs {
            rm: Reg::R1,
            rn: Reg::R2,
        },
        Sh2::Bf { disp: 0 },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R1,
        },
        Sh2::CmpHs {
            rm: Reg::R1,
            rn: Reg::R2,
        },
        Sh2::Bt { disp: 0 },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R1,
        },
        Sh2::MovLLoadPostInc {
            rm: Reg::R1,
            rn: Reg::R0,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::CmpEq {
            rm: Reg::R3,
            rn: Reg::R0,
        },
        Sh2::Bf { disp: 0 },
        Sh2::MovLLoad {
            rm: Reg::R1,
            rn: Reg::R0,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::CmpEq {
            rm: Reg::R3,
            rn: Reg::R0,
        },
        Sh2::Bf { disp: 0 },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R1,
        },
        Sh2::Add {
            rm: Reg::R1,
            rn: Reg::R2,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::MovLStore {
            rm: Reg::R2,
            rn: Reg::R3,
        },
        Sh2::MovLLoadPostInc {
            rm: Reg::SP,
            rn: Reg::R14,
        },
        Sh2::Rts,
        Sh2::MovLLoadPostInc {
            rm: Reg::SP,
            rn: Reg::R0,
        },
    ];
    let store_index = 27usize;
    for branch_index in [12usize, 20, 24] {
        instructions[branch_index] = Sh2::Bf {
            disp: branch_disp8(
                MENU_FF01_BANK_WRAPPER_ADDR + (branch_index * 2) as u32,
                MENU_FF01_BANK_WRAPPER_ADDR + (store_index * 2) as u32,
            )?,
        };
    }
    instructions[15] = Sh2::Bt {
        disp: branch_disp8(
            MENU_FF01_BANK_WRAPPER_ADDR + 15 * 2,
            MENU_FF01_BANK_WRAPPER_ADDR + (store_index * 2) as u32,
        )?,
    };

    let code_size = instructions.len() * 2;
    let literal_offset = code_size.next_multiple_of(4);
    let literals = [
        MENU_TEXT_POINTER_GLOBAL_ADDR,
        plan.target_address,
        lower_end,
        OVERFLOW_GLYPH_RELOCATED_MARKER_ADDR,
        OVERFLOW_GLYPH_BANK_MARKER_WORDS[0],
        OVERFLOW_GLYPH_BANK_MARKER_WORDS[1],
        OVERFLOW_GLYPH_BANK_STRIDE,
    ];
    let fixups = [
        (2usize, Reg::R3, GLOBAL_ADDR_LITERAL),
        (10, Reg::R1, LOWER_START_LITERAL),
        (13, Reg::R1, LOWER_END_LITERAL),
        (16, Reg::R1, MARKER_ADDR_LITERAL),
        (18, Reg::R3, MARKER_WORD0_LITERAL),
        (22, Reg::R3, MARKER_WORD1_LITERAL),
        (25, Reg::R1, BANK_STRIDE_LITERAL),
        (27, Reg::R3, GLOBAL_ADDR_LITERAL),
    ];
    let mut literal_references = Vec::with_capacity(fixups.len());
    for (word_index, register, literal_index) in fixups {
        let instruction_addr = MENU_FF01_BANK_WRAPPER_ADDR + (word_index * 2) as u32;
        let literal_addr = MENU_FF01_BANK_WRAPPER_ADDR
            + literal_offset as u32
            + (literal_index * 4) as u32;
        instructions[word_index] = Sh2::MovLPcRel {
            disp: mov_l_pc_disp(instruction_addr, literal_addr)?,
            rn: register,
        };
        literal_references.push((word_index, literal_addr));
    }

    let mut code = encode_verified_sh2_program(
        "MENU FF01 bank wrapper",
        MENU_FF01_BANK_WRAPPER_ADDR,
        &instructions,
        &literal_references,
    )?;
    code.resize(literal_offset, 0);
    for literal in literals {
        code.extend_from_slice(&literal.to_be_bytes());
    }
    ensure!(
        code.len() <= MENU_FF01_BANK_WRAPPER_STORAGE_SIZE,
        "MENU FF01 bank wrapper가 전용 저장소를 초과함: {} > {}",
        code.len(),
        MENU_FF01_BANK_WRAPPER_STORAGE_SIZE,
    );
    code.resize(MENU_FF01_BANK_WRAPPER_STORAGE_SIZE, 0);
    Ok(code)
}

fn patch_menu_ff01_bank_wrapper(
    bin_data: &mut [u8],
    plan: &text::SeqMenuExternalContinuation,
) -> Result<()> {
    let dispatch_offset = (MENU_FF01_DISPATCH_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
    let dispatch = bin_data
        .get(dispatch_offset..dispatch_offset + 4)
        .context("MENU FF01 dispatch field가 0WAKUPUY.BIN 범위를 벗어남")?;
    let current = u32::from_be_bytes(dispatch.try_into().unwrap());
    ensure!(
        current == MENU_FF01_HANDLER_ADDR,
        "MENU FF01 dispatch 원본 불일치: expected 0x{MENU_FF01_HANDLER_ADDR:08X}, got 0x{current:08X}"
    );
    for (dispatch_addr, expected_handler) in MENU_FF01_RECLAIMED_CONTROL_DISPATCHES {
        let offset = (dispatch_addr - MAIN_BIN_LOAD_ADDR) as usize;
        let field = bin_data
            .get(offset..offset + 4)
            .context("MENU FF16~FF18 dispatch field가 0WAKUPUY.BIN 범위를 벗어남")?;
        let current = u32::from_be_bytes(field.try_into().unwrap());
        ensure!(
            current == expected_handler,
            "MENU 회수 제어 dispatch 원본 불일치 at 0x{dispatch_addr:08X}: expected 0x{expected_handler:08X}, got 0x{current:08X}"
        );
    }
    let wrapper_offset = (MENU_FF01_BANK_WRAPPER_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
    let storage = bin_data
        .get(wrapper_offset..wrapper_offset + MENU_FF01_BANK_WRAPPER_STORAGE_SIZE)
        .context("MENU FF01 bank wrapper 저장소가 0WAKUPUY.BIN 범위를 벗어남")?;
    let original_storage = MENU_FF01_RECLAIMED_HANDLER_WORDS
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect::<Vec<_>>();
    ensure!(
        storage == original_storage,
        "MENU FF01 bank wrapper용 FF16~FF18 handler island 원본 불일치"
    );

    let wrapper = build_menu_ff01_bank_wrapper(plan)?;
    bin_data[wrapper_offset..wrapper_offset + wrapper.len()].copy_from_slice(&wrapper);
    bin_data[dispatch_offset..dispatch_offset + 4]
        .copy_from_slice(&MENU_FF01_BANK_WRAPPER_ADDR.to_be_bytes());
    for (dispatch_addr, _) in MENU_FF01_RECLAIMED_CONTROL_DISPATCHES {
        let offset = (dispatch_addr - MAIN_BIN_LOAD_ADDR) as usize;
        bin_data[offset..offset + 4]
            .copy_from_slice(&MENU_UNSUPPORTED_CONTROL_HANDLER_ADDR.to_be_bytes());
    }
    Ok(())
}

fn install_overflow_glyph_stress(
    scan: &mut text::ScanResult,
    spec: &OverflowGlyphCacheSpec,
) -> Result<String> {
    let diagnostic: String = spec
        .cold_chars
        .iter()
        .take(OVERFLOW_GLYPH_STRESS_CHARS)
        .collect();
    ensure!(
        diagnostic.chars().count() == OVERFLOW_GLYPH_STRESS_CHARS,
        "51-cold overflow stress에 필요한 cold 문자 부족: {}",
        spec.cold_chars.len(),
    );
    let lines: Vec<String> = diagnostic
        .chars()
        .collect::<Vec<_>>()
        .chunks(17)
        .map(|chunk| chunk.iter().collect())
        .collect();
    ensure!(
        lines.len() == 3 && lines.iter().all(|line| line.chars().count() == 17),
        "overflow stress 3×17 배치 drift"
    );
    let text = format!(
        "{{ctrl:FF0F:3F2C}}{{ctrl:FF06:0020:00B0}}{}\n{}\n{}{{ctrl:FF00}}",
        lines[0], lines[1], lines[2],
    );
    let patches = scan
        .groups
        .get_mut("OPEN_A.MES")
        .context("overflow stress용 OPEN_A.MES가 패치 대상에 없음")?;
    let patch = patches
        .iter_mut()
        .find(|patch| patch.entry_id == "OPEN_A_MES_P000")
        .context("overflow stress용 OPEN_A_MES_P000이 없음")?;
    patch.tokens = text::parse_ko_tokens(&text)?;
    Ok(diagnostic)
}

fn mov_l_pc_disp(instruction_addr: u32, literal_addr: u32) -> Result<u8> {
    let pc_base = (instruction_addr + 4) & !3;
    ensure!(
        literal_addr >= pc_base && (literal_addr - pc_base).is_multiple_of(4),
        "SH-2 MOV.L PC-relative literal 정렬/방향 불일치"
    );
    let displacement = (literal_addr - pc_base) / 4;
    ensure!(displacement <= 0xFF, "SH-2 MOV.L PC-relative 범위 초과");
    Ok(displacement as u8)
}

fn branch_disp8(instruction_addr: u32, target_addr: u32) -> Result<i8> {
    let byte_delta = i64::from(target_addr) - i64::from(instruction_addr + 4);
    ensure!(
        byte_delta.rem_euclid(2) == 0,
        "SH-2 branch target 정렬 불일치"
    );
    let displacement = byte_delta / 2;
    ensure!(
        (-128..=127).contains(&displacement),
        "SH-2 branch target 범위 초과"
    );
    Ok(displacement as i8)
}

fn encode_verified_sh2_program(
    name: &str,
    origin: u32,
    instructions: &[Sh2],
    literal_references: &[(usize, u32)],
) -> Result<Vec<u8>> {
    let mut code = Vec::with_capacity(instructions.len() * 2);

    for (index, instruction) in instructions.iter().enumerate() {
        let instruction_addr = origin
            .checked_add(
                (index as u32)
                    .checked_mul(2)
                    .context("SH-2 code size overflow")?,
            )
            .context("SH-2 instruction address overflow")?;
        let word = sh2::encode_word(instruction)
            .with_context(|| format!("{name} SH-2 encode 실패 at instruction {index}"))?;
        let decoded = sh2::decode_word(word)
            .with_context(|| format!("{name} SH-2 decode 실패 at instruction {index}"))?;
        ensure!(
            decoded == *instruction,
            "{name} SH-2 typed round-trip 실패 at instruction {index}"
        );

        let semantics = Sh2Profile::semantics(instruction, &instruction_addr)
            .with_context(|| format!("{name} SH-2 semantics 실패 at instruction {index}"))?;
        let mut expected_literals = literal_references
            .iter()
            .filter_map(|&(word_index, address)| (word_index == index).then_some(address));
        let expected_literal = expected_literals.next();
        ensure!(
            expected_literals.next().is_none(),
            "{name} SH-2 literal fixup 중복 at instruction {index}"
        );
        match (expected_literal, semantics.static_references.as_slice()) {
            (None, []) => {}
            (Some(expected), [reference]) => {
                ensure!(
                    reference.kind == ReferenceKind::Read
                        && reference.target
                            == (Reference::Memory {
                                address: expected,
                                byte_len: 4,
                            }),
                    "{name} SH-2 literal semantics 불일치 at instruction {index}"
                );
            }
            _ => anyhow::bail!(
                "{name} SH-2 static reference 집합 불일치 at instruction {index}"
            ),
        }

        let control_flow = &semantics.control_flow;
        if let Some(delay_slot) = &control_flow.delay_slot {
            ensure!(
                delay_slot.point == instruction_addr + 2,
                "{name} SH-2 delay slot 위치 불일치 at instruction {index}"
            );
            let slot = instructions
                .get(index + 1)
                .with_context(|| format!("{name} SH-2 delay slot 누락 at instruction {index}"))?;
            ensure!(
                !slot.is_illegal_delay_slot(),
                "{name} SH-2 illegal delay slot at instruction {}",
                index + 1
            );
        }
        match &control_flow.action {
            ControlAction::Continue => {
                ensure!(
                    control_flow.fallthrough == Some(instruction_addr + 2)
                        && control_flow.delay_slot.is_none(),
                    "{name} SH-2 sequential semantics 불일치 at instruction {index}"
                );
            }
            ControlAction::Transfer {
                target: ControlTarget::Direct(target),
            } => {
                ensure!(
                    instruction.branch_target(instruction_addr) == Some(*target),
                    "{name} SH-2 branch target semantics 불일치 at instruction {index}"
                );
            }
            ControlAction::Transfer {
                target: ControlTarget::Indirect(_),
            } => {
                ensure!(
                    instruction.branch_target(instruction_addr).is_none(),
                    "{name} SH-2 indirect transfer가 direct target을 노출함 at instruction {index}"
                );
            }
            ControlAction::LinkedTransfer {
                target,
                return_site,
            } => {
                ensure!(
                    *return_site == instruction_addr + 4,
                    "{name} SH-2 return site semantics 불일치 at instruction {index}"
                );
                if let ControlTarget::Direct(target) = target {
                    ensure!(
                        instruction.branch_target(instruction_addr) == Some(*target),
                        "{name} SH-2 call target semantics 불일치 at instruction {index}"
                    );
                }
            }
            ControlAction::Return { .. } | ControlAction::ExceptionReturn { .. } => {
                ensure!(
                    control_flow.fallthrough.is_none() && control_flow.delay_slot.is_some(),
                    "{name} SH-2 return semantics 불일치 at instruction {index}"
                );
            }
            ControlAction::Boundary(_) => {
                anyhow::bail!(
                    "{name} SH-2 helper에 synchronous boundary가 있음 at instruction {index}"
                )
            }
        }

        code.extend_from_slice(&word.to_be_bytes());
    }

    ensure!(
        literal_references
            .iter()
            .all(|(word_index, _)| *word_index < instructions.len()),
        "{name} SH-2 literal fixup index가 code 범위를 벗어남"
    );
    Ok(code)
}

fn build_overflow_glyph_wrapper(spec: &OverflowGlyphCacheSpec) -> Result<Vec<u8>> {
    const SOURCE_BASE_LITERAL: usize = 0;
    const CACHE_TILE_BASE_LITERAL: usize = 1;
    const VDP2_BASE_LITERAL: usize = 2;
    const MEMCPY_LITERAL: usize = 3;
    const ORIGINAL_WRITER_LITERAL: usize = 4;
    const BANK_MARKER_ADDR_LITERAL: usize = 5;
    const BANK_MARKER_WORD0_LITERAL: usize = 6;
    const BANK_MARKER_WORD1_LITERAL: usize = 7;
    const RELOCATED_SOURCE_BASE_LITERAL: usize = 8;
    const REPLICA_HELPER_SENTINEL_ADDR_LITERAL: usize = 9;
    const REPLICA_HELPER_ADDR_LITERAL: usize = 10;
    const PNCN2_SHADOW_ADDR_LITERAL: usize = 11;
    const LITERAL_COUNT: usize = 12;

    ensure!(
        spec.cache_tile_codes == overflow_glyph_cache_tile_codes()?,
        "overflow cache Zone C 연속 블록 drift"
    );

    let mut instructions = vec![
        Sh2::StsLPr { rn: Reg::SP },
        Sh2::MovLStorePreDec {
            rm: Reg::R8,
            rn: Reg::SP,
        },
        Sh2::MovLStorePreDec {
            rm: Reg::R9,
            rn: Reg::SP,
        },
        Sh2::MovLStorePreDec {
            rm: Reg::R10,
            rn: Reg::SP,
        },
        Sh2::MovReg {
            rm: Reg::R4,
            rn: Reg::R8,
        },
        // 하단 catalog를 기본 source로 두고, 상단 replica가 유효하거나
        // 방금 생성된 경우에만 아래에서 R10을 상단 source로 바꾼다.
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R10,
        },
        // 상단 bank에 이미 유효한 catalog가 있으면 초기화 helper를 건너뛴다.
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::MovLLoad {
            rm: Reg::R3,
            rn: Reg::R2,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::CmpEq {
            rm: Reg::R0,
            rn: Reg::R2,
        },
        Sh2::Bf { disp: 0 },
        Sh2::MovLDispLoad {
            disp: 1,
            rm: Reg::R3,
            rn: Reg::R2,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::CmpEq {
            rm: Reg::R0,
            rn: Reg::R2,
        },
        Sh2::Bt { disp: 0 },
        // 하단 catalog가 BG bitmap에 덮인 뒤에는 helper sentinel도 사라진다.
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::MovLLoad {
            rm: Reg::R3,
            rn: Reg::R2,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::CmpEq {
            rm: Reg::R0,
            rn: Reg::R2,
        },
        Sh2::Bf { disp: 0 },
        Sh2::MovLDispLoad {
            disp: 1,
            rm: Reg::R3,
            rn: Reg::R2,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::CmpEq {
            rm: Reg::R0,
            rn: Reg::R2,
        },
        Sh2::Bf { disp: 0 },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::Jsr { rm: Reg::R0 },
        Sh2::Nop,
        // helper는 실제 복제 완료에만 T=1을 반환한다. 현재 NBG0 bank가
        // 복제 조건과 다르면 T=0으로 돌아오므로 상단 source 선택을 건너뛴다.
        Sh2::Bf { disp: 0 },
        // 상단 marker가 이미 유효한 경로와 replica helper 성공 경로가
        // 여기로 합류한다.
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R10,
        },
        Sh2::MovReg {
            rm: Reg::R8,
            rn: Reg::R4,
        },
        Sh2::MovReg {
            rm: Reg::R4,
            rn: Reg::R1,
        },
        Sh2::AddImm {
            imm: 46,
            rn: Reg::R1,
        },
        Sh2::MovWLoad {
            rm: Reg::R1,
            rn: Reg::R0,
        },
        Sh2::ExtuW {
            rm: Reg::R0,
            rn: Reg::R0,
        },
        Sh2::MovReg {
            rm: Reg::R0,
            rn: Reg::R7,
        },
        Sh2::Shlr8 { rn: Reg::R0 },
        Sh2::AddImm {
            imm: 16,
            rn: Reg::R0,
        },
        Sh2::TstImm { imm: 0xFF },
        Sh2::Bf { disp: 0 },
        Sh2::ExtuB {
            rm: Reg::R7,
            rn: Reg::R7,
        },
        Sh2::Shll8 { rn: Reg::R7 },
        Sh2::Shlr { rn: Reg::R7 },
        Sh2::Add {
            rm: Reg::R7,
            rn: Reg::R10,
        },
        Sh2::MovLDispLoad {
            disp: 12,
            rm: Reg::R8,
            rn: Reg::R3,
        },
        Sh2::Shlr16 { rn: Reg::R3 },
        Sh2::Shlr2 { rn: Reg::R3 },
        Sh2::Shlr2 { rn: Reg::R3 },
        Sh2::MovLDispLoad {
            disp: 13,
            rm: Reg::R8,
            rn: Reg::R7,
        },
        Sh2::Shlr16 { rn: Reg::R7 },
        Sh2::Shlr2 { rn: Reg::R7 },
        Sh2::Shlr2 { rn: Reg::R7 },
        Sh2::MovImm {
            imm: 22,
            rn: Reg::R6,
        },
        Sh2::MulU {
            rm: Reg::R6,
            rn: Reg::R7,
        },
        Sh2::StsMacl { rn: Reg::R7 },
        Sh2::Add {
            rm: Reg::R3,
            rn: Reg::R7,
        },
        Sh2::MovReg {
            rm: Reg::R7,
            rn: Reg::R0,
        },
        Sh2::AndImm { imm: 63 },
        Sh2::MovReg {
            rm: Reg::R0,
            rn: Reg::R2,
        },
        Sh2::Shll { rn: Reg::R2 },
        Sh2::TstImm { imm: 32 },
        Sh2::Bt { disp: 0 },
        Sh2::AddImm {
            imm: 64,
            rn: Reg::R2,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::Add {
            rm: Reg::R3,
            rn: Reg::R2,
        },
        Sh2::MovWStore {
            rm: Reg::R2,
            rn: Reg::R1,
        },
        Sh2::MovReg {
            rm: Reg::R2,
            rn: Reg::R9,
        },
        Sh2::Shll8 { rn: Reg::R9 },
        Sh2::Shlr2 { rn: Reg::R9 },
        Sh2::Shlr { rn: Reg::R9 },
        // NBG2 4bpp/8x8/one-word auxiliary PND의 character base는
        // ((PNCN2 & 0x0C) << 15) 바이트다. PND를 만드는 동안 hardware
        // register는 이전 장면 값일 수 있으므로, VBlank가 곧 반영할
        // register shadow의 planned PNCN2를 읽는다.
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R2,
        },
        Sh2::MovWLoad {
            rm: Reg::R2,
            rn: Reg::R0,
        },
        Sh2::AndImm {
            imm: VDP2_NBG2_AUX_CHAR_BASE_MASK,
        },
        Sh2::Shll16 { rn: Reg::R0 },
        Sh2::Shlr { rn: Reg::R0 },
        Sh2::Add {
            rm: Reg::R0,
            rn: Reg::R9,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R3,
        },
        Sh2::Add {
            rm: Reg::R3,
            rn: Reg::R9,
        },
        Sh2::MovReg {
            rm: Reg::R9,
            rn: Reg::R4,
        },
        Sh2::MovReg {
            rm: Reg::R10,
            rn: Reg::R5,
        },
        Sh2::MovImm {
            imm: 16,
            rn: Reg::R6,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::Jsr { rm: Reg::R0 },
        Sh2::Nop,
        Sh2::MovImm { imm: 8, rn: Reg::R3 },
        Sh2::Shll8 { rn: Reg::R3 },
        Sh2::Add {
            rm: Reg::R3,
            rn: Reg::R9,
        },
        Sh2::AddImm {
            imm: 64,
            rn: Reg::R10,
        },
        Sh2::MovReg {
            rm: Reg::R9,
            rn: Reg::R4,
        },
        Sh2::MovReg {
            rm: Reg::R10,
            rn: Reg::R5,
        },
        Sh2::MovImm {
            imm: 16,
            rn: Reg::R6,
        },
        Sh2::Jsr { rm: Reg::R0 },
        Sh2::Nop,
    ];
    let source_base_index = 5usize;
    let replica_marker_addr_index = 6usize;
    let replica_marker_word0_index = 8usize;
    let replica_marker_word0_branch_index = 10usize;
    let replica_marker_word1_index = 12usize;
    let replica_marker_ready_branch_index = 14usize;
    let replica_helper_sentinel_addr_index = 15usize;
    let replica_helper_word0_index = 17usize;
    let replica_helper_word0_branch_index = 19usize;
    let replica_helper_word1_index = 21usize;
    let replica_helper_word1_branch_index = 23usize;
    let replica_helper_addr_index = 24usize;
    let replica_helper_check_index = 15usize;
    let replica_helper_result_branch_index = 27usize;
    let relocated_source_base_index = 28usize;
    let replica_init_ready_index = 29usize;
    let virtual_range_branch_index = 38usize;
    let cache_block_branch_index = 60usize;
    let cache_base_load_index = 62usize;
    let pncn2_addr_load_index = 69usize;
    let vdp2_base_load_index = 75usize;
    let memcpy_load_index = 80usize;
    let mut literal_fixups = vec![
        (source_base_index, Reg::R10, SOURCE_BASE_LITERAL),
        (replica_marker_addr_index, Reg::R3, BANK_MARKER_ADDR_LITERAL),
        (replica_marker_word0_index, Reg::R0, BANK_MARKER_WORD0_LITERAL),
        (replica_marker_word1_index, Reg::R0, BANK_MARKER_WORD1_LITERAL),
        (
            replica_helper_sentinel_addr_index,
            Reg::R3,
            REPLICA_HELPER_SENTINEL_ADDR_LITERAL,
        ),
        (replica_helper_word0_index, Reg::R0, BANK_MARKER_WORD0_LITERAL),
        (replica_helper_word1_index, Reg::R0, BANK_MARKER_WORD1_LITERAL),
        (replica_helper_addr_index, Reg::R0, REPLICA_HELPER_ADDR_LITERAL),
        (
            relocated_source_base_index,
            Reg::R10,
            RELOCATED_SOURCE_BASE_LITERAL,
        ),
        (cache_base_load_index, Reg::R3, CACHE_TILE_BASE_LITERAL),
        (
            pncn2_addr_load_index,
            Reg::R2,
            PNCN2_SHADOW_ADDR_LITERAL,
        ),
        (vdp2_base_load_index, Reg::R3, VDP2_BASE_LITERAL),
        (memcpy_load_index, Reg::R0, MEMCPY_LITERAL),
    ];

    let tail_index = instructions.len();
    instructions.extend([
        Sh2::MovReg {
            rm: Reg::R8,
            rn: Reg::R4,
        },
        Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R0,
        },
        Sh2::MovLLoadPostInc {
            rm: Reg::SP,
            rn: Reg::R10,
        },
        Sh2::MovLLoadPostInc {
            rm: Reg::SP,
            rn: Reg::R9,
        },
        Sh2::MovLLoadPostInc {
            rm: Reg::SP,
            rn: Reg::R8,
        },
        Sh2::LdsLPr { rm: Reg::SP },
        Sh2::Jmp { rm: Reg::R0 },
        Sh2::Nop,
    ]);
    literal_fixups.push((tail_index + 1, Reg::R0, ORIGINAL_WRITER_LITERAL));

    let replica_helper_check_addr = OVERFLOW_GLYPH_WRAPPER_ADDR
        + (replica_helper_check_index * 2) as u32;
    instructions[replica_marker_word0_branch_index] = Sh2::Bf {
        disp: branch_disp8(
            OVERFLOW_GLYPH_WRAPPER_ADDR + (replica_marker_word0_branch_index * 2) as u32,
            replica_helper_check_addr,
        )?,
    };
    let relocated_source_base_addr =
        OVERFLOW_GLYPH_WRAPPER_ADDR + (relocated_source_base_index * 2) as u32;
    instructions[replica_marker_ready_branch_index] = Sh2::Bt {
        disp: branch_disp8(
            OVERFLOW_GLYPH_WRAPPER_ADDR + (replica_marker_ready_branch_index * 2) as u32,
            relocated_source_base_addr,
        )?,
    };
    let replica_init_ready_addr =
        OVERFLOW_GLYPH_WRAPPER_ADDR + (replica_init_ready_index * 2) as u32;
    for branch_index in [
        replica_helper_word0_branch_index,
        replica_helper_word1_branch_index,
        replica_helper_result_branch_index,
    ] {
        instructions[branch_index] = Sh2::Bf {
            disp: branch_disp8(
                OVERFLOW_GLYPH_WRAPPER_ADDR + (branch_index * 2) as u32,
                replica_init_ready_addr,
            )?,
        };
    }

    let tail_addr = OVERFLOW_GLYPH_WRAPPER_ADDR + (tail_index * 2) as u32;
    instructions[virtual_range_branch_index] = Sh2::Bf {
        disp: branch_disp8(
            OVERFLOW_GLYPH_WRAPPER_ADDR + (virtual_range_branch_index * 2) as u32,
            tail_addr,
        )?,
    };
    instructions[cache_block_branch_index] = Sh2::Bt {
        disp: branch_disp8(
            OVERFLOW_GLYPH_WRAPPER_ADDR + (cache_block_branch_index * 2) as u32,
            OVERFLOW_GLYPH_WRAPPER_ADDR + (cache_base_load_index * 2) as u32,
        )?,
    };
    let code_size = instructions.len() * 2;
    let literal_offset = code_size.next_multiple_of(4);
    ensure!(
        literal_offset + LITERAL_COUNT * 4 == OVERFLOW_GLYPH_WRAPPER_SIZE,
        "overflow glyph wrapper layout drift"
    );

    let mut literals = [0u32; LITERAL_COUNT];
    literals[SOURCE_BASE_LITERAL] =
        VDP2_FONT_BASE_ADDR + OVERFLOW_GLYPH_COLD_ACTIVE_OFFSET as u32;
    literals[CACHE_TILE_BASE_LITERAL] = u32::from(spec.cache_tile_codes[0]);
    literals[VDP2_BASE_LITERAL] = VDP2_FONT_BASE_ADDR;
    literals[MEMCPY_LITERAL] = MEMCPY_ADDR;
    literals[ORIGINAL_WRITER_LITERAL] = PND_WRITER_ADDR;
    literals[BANK_MARKER_ADDR_LITERAL] = OVERFLOW_GLYPH_RELOCATED_MARKER_ADDR;
    literals[BANK_MARKER_WORD0_LITERAL] = OVERFLOW_GLYPH_BANK_MARKER_WORDS[0];
    literals[BANK_MARKER_WORD1_LITERAL] = OVERFLOW_GLYPH_BANK_MARKER_WORDS[1];
    literals[RELOCATED_SOURCE_BASE_LITERAL] = VDP2_FONT_BASE_ADDR
        + OVERFLOW_GLYPH_BANK_STRIDE
        + OVERFLOW_GLYPH_COLD_ACTIVE_OFFSET as u32;
    literals[REPLICA_HELPER_SENTINEL_ADDR_LITERAL] =
        OVERFLOW_GLYPH_REPLICA_HELPER_SENTINEL_ADDR;
    literals[REPLICA_HELPER_ADDR_LITERAL] = OVERFLOW_GLYPH_REPLICA_HELPER_ADDR;
    literals[PNCN2_SHADOW_ADDR_LITERAL] = VDP2_PNCN2_SHADOW_ADDR;

    let mut literal_references = Vec::with_capacity(literal_fixups.len());
    for (word_index, register, literal_index) in literal_fixups {
        let instruction_addr = OVERFLOW_GLYPH_WRAPPER_ADDR + (word_index * 2) as u32;
        let literal_addr =
            OVERFLOW_GLYPH_WRAPPER_ADDR + literal_offset as u32 + (literal_index * 4) as u32;
        instructions[word_index] = Sh2::MovLPcRel {
            disp: mov_l_pc_disp(instruction_addr, literal_addr)?,
            rn: register,
        };
        literal_references.push((word_index, literal_addr));
    }

    let mut code = encode_verified_sh2_program(
        "overflow glyph wrapper",
        OVERFLOW_GLYPH_WRAPPER_ADDR,
        &instructions,
        &literal_references,
    )?;
    code.resize(literal_offset, 0x00);
    for literal in literals {
        code.extend_from_slice(&literal.to_be_bytes());
    }
    ensure!(
        code.len() == OVERFLOW_GLYPH_WRAPPER_SIZE,
        "overflow glyph wrapper 크기 drift: {}",
        code.len()
    );
    Ok(code)
}

fn patch_overflow_glyph_cache_hook(bin_data: &mut [u8]) -> Result<()> {
    for address in PND_WRITER_LITERAL_ADDRS {
        let offset = (address - MAIN_BIN_LOAD_ADDR) as usize;
        let field = bin_data
            .get(offset..offset + 4)
            .context("PND writer literal이 바이너리 범위를 벗어남")?;
        let current = u32::from_be_bytes(field.try_into().unwrap());
        ensure!(
            current == PND_WRITER_ADDR,
            "PND writer literal 불일치 at 0x{address:08X}: expected 0x{PND_WRITER_ADDR:08X}, got 0x{current:08X}"
        );
    }

    let observed_consumers: Vec<u32> = bin_data
        .chunks_exact(4)
        .enumerate()
        .filter_map(|(index, bytes)| {
            let word = u32::from_be_bytes(bytes.try_into().unwrap());
            (word == PND_WRITER_ADDR)
                .then_some(MAIN_BIN_LOAD_ADDR + (index * 4) as u32)
        })
        .collect();
    ensure!(
        observed_consumers == PND_WRITER_LITERAL_ADDRS,
        "PND writer consumer inventory 불일치: expected {:?}, got {:?}",
        PND_WRITER_LITERAL_ADDRS,
        observed_consumers,
    );

    for address in PND_WRITER_LITERAL_ADDRS {
        let offset = (address - MAIN_BIN_LOAD_ADDR) as usize;
        bin_data[offset..offset + 4].copy_from_slice(&OVERFLOW_GLYPH_WRAPPER_ADDR.to_be_bytes());
    }
    Ok(())
}

fn reject_unproven_runtime_font_poc(enabled: bool) -> Result<()> {
    ensure!(
        !enabled,
        "--runtime-font-poc는 기존 hook 저장소 0x0602F144가 실행 코드로 확인되어 안전한 전용 hook이 검증될 때까지 비활성화됨"
    );
    Ok(())
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
struct TextGlyphLayoutIssue {
    source: String,
    entry_id: String,
    ch: char,
    tile_code: u16,
    overwritten: bool,
}

fn is_korean_text_char(ch: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&ch)
        || ('\u{1100}'..='\u{11FF}').contains(&ch)
        || ('\u{3131}'..='\u{318E}').contains(&ch)
}

fn validate_menu_ff01_reclaimed_control_inventory(scans: &[&text::ScanResult]) -> Result<()> {
    let mut consumers = Vec::new();
    for scan in scans {
        for (source, patches) in &scan.groups {
            for patch in patches {
                for token in &patch.tokens {
                    let text::TextToken::Ctrl(words) = token else {
                        continue;
                    };
                    let Some(code) = words.first() else {
                        continue;
                    };
                    if MENU_FF01_RECLAIMED_CONTROL_CODES.contains(code) {
                        consumers.push(format!(
                            "{source}#{}:0x{code:04X}",
                            patch.entry_id
                        ));
                    }
                }
            }
        }
    }
    ensure!(
        consumers.is_empty(),
        "MENU FF01 wrapper가 회수하는 FF16~FF18 제어 handler를 번역 코퍼스가 사용함: {}",
        consumers.join(", ")
    );
    Ok(())
}

fn collect_translation_json_paths(dir: &Path, paths: &mut Vec<std::path::PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)
        .with_context(|| format!("{} 디렉토리 읽기 실패", dir.display()))?
    {
        let path = entry
            .with_context(|| format!("{} 디렉토리 엔트리 읽기 실패", dir.display()))?
            .path();
        if path.is_dir() {
            collect_translation_json_paths(&path, paths)?;
        } else if path.extension().is_some_and(|extension| extension == "json") {
            paths.push(path);
        }
    }
    Ok(())
}

fn validate_menu_ff01_reclaimed_source_documents(
    documents: &[(&str, &serde_json::Value)],
) -> Result<usize> {
    fn visit_raw_entries(
        value: &serde_json::Value,
        source: &str,
        consumers: &mut Vec<String>,
        entry_count: &mut usize,
    ) -> Result<()> {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(raw_hex) = object.get("raw_hex").and_then(|value| value.as_str()) {
                    *entry_count += 1;
                    let identity = object
                        .get("id")
                        .or_else(|| object.get("offset"))
                        .and_then(|value| value.as_str())
                        .unwrap_or("unknown");
                    let raw_bytes = raw_hex
                        .split_whitespace()
                        .map(|byte| {
                            u8::from_str_radix(byte, 16).with_context(|| {
                                format!("{source}#{identity} raw_hex 파싱 실패: {byte}")
                            })
                        })
                        .collect::<Result<Vec<_>>>()?;
                    ensure!(
                        raw_bytes.len().is_multiple_of(2),
                        "{source}#{identity} raw_hex 길이가 홀수임: {}",
                        raw_bytes.len()
                    );
                    for word in raw_bytes
                        .chunks_exact(2)
                        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
                    {
                        if MENU_FF01_RECLAIMED_CONTROL_CODES.contains(&word) {
                            consumers.push(format!("{source}#{identity}:0x{word:04X}"));
                        }
                    }
                }
                for child in object.values() {
                    visit_raw_entries(child, source, consumers, entry_count)?;
                }
            }
            serde_json::Value::Array(array) => {
                for child in array {
                    visit_raw_entries(child, source, consumers, entry_count)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    let mut consumers = Vec::new();
    let mut entry_count = 0usize;
    for (source, value) in documents {
        visit_raw_entries(value, source, &mut consumers, &mut entry_count)?;
    }
    ensure!(
        consumers.is_empty(),
        "MENU FF01 wrapper가 회수하는 FF16~FF18 제어 handler를 원문 코퍼스가 사용함: {}",
        consumers.join(", ")
    );
    Ok(entry_count)
}

fn validate_menu_ff01_reclaimed_source_inventory(roots: &[&Path]) -> Result<(usize, usize)> {
    let mut json_paths = Vec::new();
    for root in roots {
        collect_translation_json_paths(root, &mut json_paths)?;
    }
    json_paths.sort();
    json_paths.dedup();

    let mut documents = Vec::new();
    for path in &json_paths {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("{} 읽기 실패", path.display()))?;
        let value: serde_json::Value = serde_json::from_str(&content)
            .with_context(|| format!("{} JSON 파싱 실패", path.display()))?;
        documents.push((path.display().to_string(), value));
    }
    let document_refs: Vec<(&str, &serde_json::Value)> = documents
        .iter()
        .map(|(source, value)| (source.as_str(), value))
        .collect();
    let entry_count = validate_menu_ff01_reclaimed_source_documents(&document_refs)?;
    Ok((json_paths.len(), entry_count))
}

fn collect_text_glyph_layout_issues(
    scans: &[&text::ScanResult],
    table: &text::GlyphTable,
    overwritten_tiles: &HashSet<u16>,
) -> Vec<TextGlyphLayoutIssue> {
    let mut issues = Vec::new();

    for scan in scans {
        for (source, patches) in &scan.groups {
            for patch in patches {
                for token in &patch.tokens {
                    let text::TextToken::Text(run) = token else {
                        continue;
                    };
                    if !run.chars().any(is_korean_text_char) {
                        continue;
                    }

                    for ch in run.chars().filter(|&ch| !is_korean_text_char(ch)) {
                        let Some(tile_code) = table.encode_char(ch) else {
                            continue;
                        };
                        let overwritten = overwritten_tiles.contains(&tile_code);
                        if overwritten || !korean::is_16x16_text_tile_start(tile_code) {
                            issues.push(TextGlyphLayoutIssue {
                                source: source.clone(),
                                entry_id: patch.entry_id.clone(),
                                ch,
                                tile_code,
                                overwritten,
                            });
                        }
                    }
                }
            }
        }
    }

    issues.sort();
    issues.dedup();
    issues
}

fn validate_text_glyph_layouts(
    scans: &[&text::ScanResult],
    table: &text::GlyphTable,
    overwritten_tiles: &HashSet<u16>,
) -> Result<()> {
    let issues = collect_text_glyph_layout_issues(scans, table, overwritten_tiles);
    if issues.is_empty() {
        return Ok(());
    }

    let examples = issues
        .iter()
        .take(12)
        .map(|issue| {
            let reason = if issue.overwritten {
                "한글 덮어쓰기 충돌"
            } else {
                "16×16 시작 타일 아님"
            };
            format!(
                "{}#{} '{}'→0x{:04X} ({})",
                issue.source, issue.entry_id, issue.ch, issue.tile_code, reason
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    anyhow::bail!(
        "한글과 같은 렌더 run의 글리프 레이아웃 오류 {}건: {}",
        issues.len(),
        examples
    )
}

#[cfg(test)]
mod runtime_font_tests {
    use super::*;

    #[test]
    fn sh2_program_verifier_rejects_literal_reference_drift() {
        let origin = 0x0600_4000;
        let instructions = [Sh2::MovLPcRel {
            disp: 0,
            rn: Reg::R1,
        }];

        assert_eq!(
            encode_verified_sh2_program("test", origin, &instructions, &[(0, origin + 4)])
                .unwrap(),
            [0xD1, 0x00]
        );
        let error =
            encode_verified_sh2_program("test", origin, &instructions, &[(0, origin + 8)])
                .unwrap_err();
        assert!(error.to_string().contains("literal semantics 불일치"));
    }

    fn menu_value_patch(
        entry_id: &str,
        offset: usize,
        text: &str,
        orig_tiles: usize,
    ) -> text::PatchEntry {
        text::PatchEntry {
            offset,
            orig_len: (orig_tiles + 1) * 2,
            tokens: vec![
                text::TextToken::Text(text.to_string()),
                text::TextToken::Ctrl(vec![0xFF00]),
            ],
            entry_id: entry_id.to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        }
    }

    fn menu_value_patches() -> Vec<text::PatchEntry> {
        vec![
            menu_value_patch("MENU_SEQ_E437", 0xA006, "보통", 3),
            menu_value_patch("MENU_SEQ_E438", 0xA010, "빠름", 3),
            menu_value_patch("MENU_SEQ_E439", 0xA018, "고속", 4),
            menu_value_patch("MENU_SEQ_E440", 0xA022, "초고속", 4),
            menu_value_patch("MENU_SEQ_E441", 0xA042, "보통", 3),
            menu_value_patch("MENU_SEQ_E442", 0xA04A, "확대", 4),
            menu_value_patch("MENU_SEQ_E443", 0xA056, "보통", 3),
            menu_value_patch("MENU_SEQ_E444", 0xA060, "투명", 3),
            menu_value_patch("MENU_SEQ_E445", 0xA074, "보통", 3),
            menu_value_patch("MENU_SEQ_E446", 0xA07E, "투명", 3),
            menu_value_patch("MENU_SEQ_X0281", 0xA004, " 보통", 4),
            menu_value_patch("MENU_SEQ_X0282", 0xA00E, " 빠름", 4),
            menu_value_patch("MENU_SEQ_X0283", 0xA02C, "  없음", 4),
            menu_value_patch("MENU_SEQ_X0284", 0xA036, "  있음", 4),
            menu_value_patch("MENU_SEQ_X0285", 0xA040, " 보통", 4),
            menu_value_patch("MENU_SEQ_X0286", 0xA054, " 보통", 4),
            menu_value_patch("MENU_SEQ_X0287", 0xA05E, " 투명", 4),
            menu_value_patch("MENU_SEQ_X0288", 0xA068, "  없음", 4),
            menu_value_patch("MENU_SEQ_X0289", 0xA072, " 보통", 4),
            menu_value_patch("MENU_SEQ_X0290", 0xA07C, " 투명", 4),
        ]
    }

    #[test]
    fn menu_setting_values_pad_to_their_original_visible_width() {
        let mut patches = menu_value_patches();

        assert_eq!(pad_menu_settings_value_fields(&mut patches).unwrap(), 20);
        for patch in &patches {
            let body = &patch.tokens[..patch.tokens.len() - 1];
            assert_eq!(
                menu_setting_visible_tiles(body, &patch.entry_id).unwrap(),
                patch.orig_len / 2 - 1
            );
        }
        assert!(patches.iter().all(|patch| patch.no_pad));
        assert_eq!(
            patches[5].tokens,
            vec![
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Text("확대".to_string()),
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Ctrl(vec![0xFF00]),
            ]
        );
        assert_eq!(
            patches[2].tokens,
            vec![
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Text("고속".to_string()),
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Ctrl(vec![0xFF00]),
            ]
        );
        assert_eq!(
            patches[0].tokens,
            vec![
                text::TextToken::Text("보통".to_string()),
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Ctrl(vec![0xFF00]),
            ]
        );
        assert_eq!(
            patches[10].tokens,
            vec![
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Text("보통".to_string()),
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Ctrl(vec![0xFF00]),
            ]
        );
        let dash_stop_none = patches
            .iter()
            .find(|patch| patch.entry_id == "MENU_SEQ_X0283")
            .unwrap();
        assert_eq!(
            dash_stop_none.tokens,
            vec![
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Text("없음".to_string()),
                text::TextToken::Text(" ".to_string()),
                text::TextToken::Ctrl(vec![0xFF00]),
            ]
        );
    }

    #[test]
    fn menu_setting_value_padding_fails_when_the_policy_set_drifts() {
        let mut patches = vec![menu_value_patch("MENU_SEQ_E442", 0xA04A, "확대", 4)];
        let error = pad_menu_settings_value_fields(&mut patches).unwrap_err();
        assert!(error.to_string().contains("설정 값 패치 ID 누락"));
    }

    #[test]
    fn menu_setting_value_padding_fails_when_overlapping_scans_disagree() {
        let mut patches = menu_value_patches();
        patches[10].tokens[0] = text::TextToken::Text(" 빠름".to_string());
        let error = pad_menu_settings_value_fields(&mut patches).unwrap_err();
        assert!(error.to_string().contains("overlap 바이트열 drift"));
    }

    fn main_bin_with_font_size(size: u32) -> Vec<u8> {
        let file_offset = (FONT16B_RECORD_SIZE_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        let mut data = vec![0u8; file_offset + 4];
        data[file_offset..file_offset + 4].copy_from_slice(&size.to_be_bytes());
        data
    }

    #[test]
    fn patches_font16b_runtime_size_in_big_endian() {
        let mut data = main_bin_with_font_size(FONT16B_ORIGINAL_SIZE);
        patch_font16b_runtime_size(&mut data, 0x0001_FF00).unwrap();

        let file_offset = (FONT16B_RECORD_SIZE_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        assert_eq!(
            &data[file_offset..file_offset + 4],
            &[0x00, 0x01, 0xFF, 0x00]
        );
    }

    #[test]
    fn accepts_an_already_patched_font16b_runtime_size() {
        let mut data = main_bin_with_font_size(0x0001_FF00);
        patch_font16b_runtime_size(&mut data, 0x0001_FF00).unwrap();
    }

    #[test]
    fn rejects_an_unknown_font16b_runtime_size() {
        let mut data = main_bin_with_font_size(0x1234_5678);
        let error = patch_font16b_runtime_size(&mut data, 0x0001_FF00).unwrap_err();
        assert!(error.to_string().contains("런타임 크기 필드 불일치"));
    }

    #[test]
    fn updates_seq_runtime_size_fields_by_unique_record_name() {
        for spec in [
            &FIRE_GA_GROWTH_POC,
            &WAKU_GA_GROWTH_POC,
            &STAGE_KO_GROWTH_POC,
            &STAGE_KO_COLD_R_GROWTH_POC,
        ] {
            let (mut data, offset) =
                main_bin_with_named_file_record(spec.file_name, spec.original_size);

            patch_seq_runtime_size_by_name(
                &mut data,
                spec.file_name,
                spec.original_size,
                spec.original_size + 2,
            )
            .unwrap();

            assert_eq!(
                &data[offset..offset + 4],
                &(spec.original_size + 2).to_be_bytes()
            );
        }
    }

    fn main_bin_with_named_file_record(file_name: &str, size: u32) -> (Vec<u8>, usize) {
        let table_offset = (MAIN_FILE_RECORD_TABLE_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        let name_offset = 0x100;
        let mut data = vec![0u8; table_offset + MAIN_FILE_RECORD_SIZE];
        data[name_offset..name_offset + file_name.len()].copy_from_slice(file_name.as_bytes());
        let name_pointer = MAIN_BIN_LOAD_ADDR + name_offset as u32;
        data[table_offset + MAIN_FILE_RECORD_NAME_POINTER_OFFSET
            ..table_offset + MAIN_FILE_RECORD_NAME_POINTER_OFFSET + 4]
            .copy_from_slice(&name_pointer.to_be_bytes());
        let size_offset = table_offset + MAIN_FILE_RECORD_DECOMPRESSED_SIZE_OFFSET;
        data[size_offset..size_offset + 4].copy_from_slice(&size.to_be_bytes());
        (data, size_offset)
    }

    #[test]
    fn patches_seq_runtime_size_by_unique_file_record_name() {
        let (mut data, size_offset) = main_bin_with_named_file_record("WAKU_GA.SEQ", 0x2550);

        patch_seq_runtime_size_by_name(&mut data, "WAKU_GA.SEQ", 0x2550, 0x2584).unwrap();

        assert_eq!(
            &data[size_offset..size_offset + 4],
            &0x2584u32.to_be_bytes()
        );
    }

    #[test]
    fn rejects_named_seq_runtime_size_drift() {
        let (mut data, _) = main_bin_with_named_file_record("WAKU_GA.SEQ", 0x1234);

        let error =
            patch_seq_runtime_size_by_name(&mut data, "WAKU_GA.SEQ", 0x2550, 0x2584).unwrap_err();

        assert!(error.to_string().contains("런타임 크기 필드 불일치"));
    }

    fn binary_text_main_fixture(index: usize, original: &[u8]) -> Vec<u8> {
        let table_offset = (BINARY_TEXT_TABLE_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        let mut data = vec![
            0u8;
            table_offset + BINARY_TEXT_ENTRY_COUNT * BINARY_TEXT_ENTRY_SIZE
        ];
        let stride_offset =
            (BINARY_TEXT_STRIDE_INSTRUCTION_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        data[stride_offset..stride_offset + 2]
            .copy_from_slice(&[0xE1, BINARY_TEXT_ENTRY_SIZE as u8]);
        let literal_offset = (BINARY_TEXT_TABLE_LITERAL_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        data[literal_offset..literal_offset + 4]
            .copy_from_slice(&BINARY_TEXT_TABLE_ADDR.to_be_bytes());
        let runtime_offset = table_offset + index * BINARY_TEXT_ENTRY_SIZE;
        data[runtime_offset..runtime_offset + original.len()].copy_from_slice(original);
        data
    }

    fn binary_text_test_table() -> text::GlyphTable {
        text::GlyphTable::from_charmap_json(
            r#"{
                "zone_a":{"tile_offset":2,"chars":[" ","!"]},
                "zone_b":{"tile_offset":128,"chars":[]},
                "zone_c":{"tile_offset":768,"chars":["방","해","하","지","마"]}
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn binary_text_patch_preserves_runtime_cell_start_for_longer_korean() {
        let index = 2;
        let original = [
            0x05, 0xAC, 0x06, 0x1E, 0x05, 0x80, 0x05, 0x8E, 0x06, 0x24, 0x04, 0x3E,
            0xFF, 0x00,
        ];
        let mut data = binary_text_main_fixture(index, &original);
        let table = binary_text_test_table();
        let tokens = text::parse_ko_tokens("방해하지 마!{ctrl:FF00}").unwrap();
        let expected = text::encode_tokens(&tokens, &table).unwrap();
        let patch = text::PatchEntry {
            offset: 0x0608_0ABA,
            orig_len: 28,
            tokens,
            entry_id: "BIN_STR_E0002".to_string(),
            replacements: None,
            no_pad: false,
            preserve_full: false,
        };

        assert_eq!(patch_binary_text_table(&mut data, &[patch], &table).unwrap(), 1);

        let runtime_offset =
            (BINARY_TEXT_TABLE_ADDR - MAIN_BIN_LOAD_ADDR) as usize
                + index * BINARY_TEXT_ENTRY_SIZE;
        assert_eq!(&data[runtime_offset..runtime_offset + expected.len()], expected);
        assert_eq!(&data[runtime_offset - 2..runtime_offset], &[0x00, 0x00]);
        assert!(data[runtime_offset + expected.len()
            ..runtime_offset + BINARY_TEXT_ENTRY_SIZE]
            .iter()
            .all(|&byte| byte == 0));
    }

    #[test]
    fn binary_text_patch_rejects_translation_larger_than_runtime_cell() {
        let index = 2;
        let original = [0x05, 0xAC, 0xFF, 0x00];
        let mut data = binary_text_main_fixture(index, &original);
        let table = binary_text_test_table();
        let mut tokens = vec![text::TextToken::Tile(0x0300); 12];
        tokens.push(text::TextToken::Ctrl(vec![0xFF00]));
        let patch = text::PatchEntry {
            offset: 0x0608_0ABA,
            orig_len: 28,
            tokens,
            entry_id: "BIN_STR_E0002".to_string(),
            replacements: None,
            no_pad: false,
            preserve_full: false,
        };

        let error = patch_binary_text_table(&mut data, &[patch], &table).unwrap_err();

        assert!(error.to_string().contains("26B > 런타임 셀 24B"));
    }

    fn scan_with_text(source: &str, entry_id: &str, run: &str) -> text::ScanResult {
        let mut groups = HashMap::new();
        groups.insert(
            source.to_string(),
            vec![text::PatchEntry {
                offset: 0,
                orig_len: 2,
                tokens: vec![text::TextToken::Text(run.to_string())],
                entry_id: entry_id.to_string(),
                replacements: None,
                no_pad: false,
                preserve_full: false,
            }],
        );
        text::ScanResult {
            groups,
            file_count: 1,
            entry_count: 1,
        }
    }

    #[test]
    fn rejects_zone_a_punctuation_in_korean_render_run() {
        let table = text::GlyphTable::from_charmap_json(
            r#"{
                "zone_a":{"tile_offset":99,"chars":[","]},
                "zone_b":{"tile_offset":128,"chars":[]},
                "zone_c":{"tile_offset":768,"chars":[]}
            }"#,
        )
        .unwrap();
        let scan = scan_with_text("OPEN_A.MES", "OPEN_A_MES_P003", "그치, 카 군!");

        let error = validate_text_glyph_layouts(&[&scan], &table, &HashSet::new()).unwrap_err();

        assert!(error.to_string().contains("','"));
        assert!(error.to_string().contains("0x0063"));
    }

    #[test]
    fn accepts_preserved_zone_c_punctuation_in_korean_render_run() {
        let table = text::GlyphTable::from_charmap_json(
            &std::fs::read_to_string("assets/font16b_charmap.json").unwrap(),
        )
        .unwrap();
        let scan = scan_with_text("OPEN_A.MES", "OPEN_A_MES_P003", "그치, 카 군!");

        validate_text_glyph_layouts(&[&scan], &table, &HashSet::new()).unwrap();
    }

    #[test]
    fn rejects_non_korean_glyph_overwritten_by_dynamic_mapping() {
        let table = text::GlyphTable::from_charmap_json(
            &std::fs::read_to_string("assets/font16b_charmap.json").unwrap(),
        )
        .unwrap();
        let scan = scan_with_text("TEST.MES", "TEST_P000", "가;나");
        let overwritten = HashSet::from([table.encode_char(';').unwrap()]);

        let error = validate_text_glyph_layouts(&[&scan], &table, &overwritten).unwrap_err();

        assert!(error.to_string().contains("한글 덮어쓰기 충돌"));
    }

    #[test]
    fn appends_waku_entry_and_relocates_only_its_direct_pointer() {
        let spec = &WAKU_GA_GROWTH_POC;
        let mut seq = vec![0u8; spec.original_size as usize];
        let entry = [
            0x09, 0xB6, 0x05, 0x2A, 0x0A, 0x28, 0x05, 0x8E, 0x05, 0x04, 0x04, 0x3E, 0xFF, 0x00,
        ];
        seq[spec.growth_offset..spec.growth_offset + entry.len()].copy_from_slice(&entry);
        let pointer_field = spec.append_pointer_field.unwrap();
        seq[pointer_field..pointer_field + 4]
            .copy_from_slice(&(0x0020_9000u32 + spec.growth_offset as u32).to_be_bytes());
        let charmap = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
        let table = text::GlyphTable::from_charmap_json(&charmap).unwrap();

        let (patched, report) = build_seq_growth_poc(&seq, &table, spec).unwrap();

        assert_eq!(patched.len(), seq.len() + 18);
        assert_eq!(
            &patched[pointer_field..pointer_field + 4],
            &0x0020_B550u32.to_be_bytes()
        );
        assert_eq!(
            &patched[spec.growth_offset..spec.growth_offset + 14],
            &entry
        );
        assert_eq!(
            &patched[seq.len()..],
            &[
                0x00, 0x80, 0x00, 0x80, 0x09, 0xB6, 0x05, 0x2A, 0x0A, 0x28, 0x05, 0x8E, 0x05, 0x04,
                0x04, 0x3E, 0xFF, 0x00,
            ]
        );
        assert_eq!(report.pointer_candidates, 1);
        assert_eq!(report.pointer_fields_moved, 0);
        assert_eq!(report.pointer_values_changed, 1);
    }

    #[test]
    fn appends_waku_korean_display_diagnostic() {
        let spec = &WAKU_GA_KO_GROWTH_POC;
        let mut seq = vec![0u8; spec.original_size as usize];
        let entry = [
            0x09, 0xB6, 0x05, 0x2A, 0x0A, 0x28, 0x05, 0x8E, 0x05, 0x04, 0x04, 0x3E, 0xFF, 0x00,
        ];
        seq[spec.growth_offset..spec.growth_offset + entry.len()].copy_from_slice(&entry);
        let pointer_field = spec.append_pointer_field.unwrap();
        seq[pointer_field..pointer_field + 4]
            .copy_from_slice(&(0x0020_9000u32 + spec.growth_offset as u32).to_be_bytes());
        let charmap = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
        let mut table = text::GlyphTable::from_charmap_json(&charmap).unwrap();
        for (index, ch) in "밖으로 나가자!".chars().enumerate() {
            if table.encode_char(ch).is_none() {
                table.add_mapping(0x7000 + index as u16, ch);
            }
        }

        let (patched, report) = build_seq_growth_poc(&seq, &table, spec).unwrap();

        assert_eq!(patched.len(), seq.len() + 18);
        assert!(patched[seq.len()..].ends_with(&[0xFF, 0x00]));
        assert_eq!(report.pointer_values_changed, 1);
    }

    #[test]
    fn appends_waku_korean_cold_display_diagnostic() {
        let spec = &WAKU_GA_KO_COLD_GROWTH_POC;
        let mut seq = vec![0u8; spec.original_size as usize];
        let entry = [
            0x09, 0xB6, 0x05, 0x2A, 0x0A, 0x28, 0x05, 0x8E, 0x05, 0x04, 0x04, 0x3E, 0xFF, 0x00,
        ];
        seq[spec.growth_offset..spec.growth_offset + entry.len()].copy_from_slice(&entry);
        let pointer_field = spec.append_pointer_field.unwrap();
        seq[pointer_field..pointer_field + 4]
            .copy_from_slice(&(0x0020_9000u32 + spec.growth_offset as u32).to_be_bytes());
        let charmap = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
        let mut table = text::GlyphTable::from_charmap_json(&charmap).unwrap();
        for (index, ch) in "나가고니다!".chars().enumerate() {
            if table.encode_char(ch).is_none() {
                table.add_mapping(0x7000 + index as u16, ch);
            }
        }
        assert!(table.encode_char('픕').is_none());
        table.add_mapping(0xF00C, '픕');

        let (patched, report) = build_seq_growth_poc(&seq, &table, spec).unwrap();
        let appendix = &patched[seq.len()..];

        assert_eq!(patched.len(), seq.len() + 16);
        assert_eq!(appendix.len(), 16);
        assert!(appendix.chunks_exact(2).any(|code| code == [0xF0, 0x0C]));
        assert!(appendix.ends_with(&[0xFF, 0x00]));
        assert_eq!(report.pointer_values_changed, 1);
    }

    #[test]
    fn appends_stage_korean_choice_and_expands_its_box() {
        let spec = &STAGE_KO_GROWTH_POC;
        let geometry = spec.choice_geometry.unwrap();
        let mut seq = vec![0u8; spec.original_size as usize];
        let entry = [
            0x09, 0x32, 0x05, 0x2A, 0x09, 0x2A, 0x05, 0x94, 0x05, 0x8E, 0xFF, 0x00,
        ];
        seq[spec.growth_offset..spec.growth_offset + entry.len()].copy_from_slice(&entry);
        let pointer_field = spec.append_pointer_field.unwrap();
        seq[pointer_field..pointer_field + 4]
            .copy_from_slice(&(0x0020_9000u32 + spec.growth_offset as u32).to_be_bytes());
        seq[geometry.block_offset..geometry.block_offset + 4]
            .copy_from_slice(&0x8402_0032u32.to_be_bytes());
        for (relative, value) in [
            (0x58, geometry.original_x),
            (0x80, geometry.original_width),
            (0x82, geometry.height),
            (0x94, geometry.original_width),
            (0x96, geometry.height),
        ] {
            let offset = geometry.block_offset + relative;
            seq[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
        }

        let charmap = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
        let mut table = text::GlyphTable::from_charmap_json(&charmap).unwrap();
        for (index, ch) in "밖으로 나가자!".chars().enumerate() {
            if table.encode_char(ch).is_none() {
                table.add_mapping(0x7000 + index as u16, ch);
            }
        }

        let (patched, report) = build_seq_growth_poc(&seq, &table, spec).unwrap();

        assert_eq!(patched.len(), seq.len() + 18);
        assert_eq!(
            &patched[pointer_field..pointer_field + 4],
            &0x0020_D6C0u32.to_be_bytes()
        );
        assert_eq!(
            u16::from_be_bytes(
                patched[geometry.block_offset + 0x58..geometry.block_offset + 0x5A]
                    .try_into()
                    .unwrap()
            ),
            geometry.expanded_x
        );
        for relative in [0x80, 0x94] {
            assert_eq!(
                u16::from_be_bytes(
                    patched[geometry.block_offset + relative..geometry.block_offset + relative + 2]
                        .try_into()
                        .unwrap()
                ),
                geometry.expanded_width
            );
        }
        assert_eq!(report.pointer_values_changed, 1);
    }

    #[test]
    fn appends_stage_korean_cold_choices_and_expands_their_boxes() {
        for spec in [&STAGE_KO_COLD_GROWTH_POC, &STAGE_KO_COLD_R_GROWTH_POC] {
            let geometry = spec.choice_geometry.unwrap();
            let mut seq = vec![0u8; spec.original_size as usize];
            let entry: &[u8] = if spec.growth_original_len == 12 {
                &[
                    0x09, 0x32, 0x05, 0x2A, 0x09, 0x2A, 0x05, 0x94, 0x05, 0x8E, 0xFF, 0x00,
                ]
            } else {
                &[
                    0x05, 0x12, 0x05, 0x12, 0x05, 0x2A, 0x09, 0x2A, 0x05, 0x94, 0x05, 0x9A, 0xFF,
                    0x00,
                ]
            };
            seq[spec.growth_offset..spec.growth_offset + entry.len()].copy_from_slice(&entry);
            let pointer_field = spec.append_pointer_field.unwrap();
            seq[pointer_field..pointer_field + 4]
                .copy_from_slice(&(0x0020_9000u32 + spec.growth_offset as u32).to_be_bytes());
            seq[geometry.block_offset..geometry.block_offset + 4]
                .copy_from_slice(&0x8402_0032u32.to_be_bytes());
            for (relative, value) in [
                (0x58, geometry.original_x),
                (0x80, geometry.original_width),
                (0x82, geometry.height),
                (0x94, geometry.original_width),
                (0x96, geometry.height),
            ] {
                let offset = geometry.block_offset + relative;
                seq[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
            }

            let charmap = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
            let mut table = text::GlyphTable::from_charmap_json(&charmap).unwrap();
            for (index, ch) in "나가고니다!".chars().enumerate() {
                if table.encode_char(ch).is_none() {
                    table.add_mapping(0x7000 + index as u16, ch);
                }
            }
            assert!(table.encode_char('픕').is_none());
            table.add_mapping(0xF00C, '픕');

            let (patched, report) = build_seq_growth_poc(&seq, &table, spec).unwrap();
            let appendix = &patched[seq.len()..];

            assert_eq!(patched.len(), seq.len() + 16);
            assert_eq!(
                &patched[pointer_field..pointer_field + 4],
                &(0x0020_9000u32 + seq.len() as u32).to_be_bytes()
            );
            assert!(appendix.chunks_exact(2).any(|code| code == [0xF0, 0x0C]));
            assert!(appendix.ends_with(&[0xFF, 0x00]));
            for relative in [0x80, 0x94] {
                assert_eq!(
                    u16::from_be_bytes(
                        patched[geometry.block_offset + relative
                            ..geometry.block_offset + relative + 2]
                            .try_into()
                            .unwrap()
                    ),
                    geometry.expanded_width
                );
            }
            assert_eq!(report.pointer_values_changed, 1);
        }
    }

    #[test]
    fn stage_growth_diagnostic_preserves_the_sibling_choice_translation() {
        let spec = &STAGE_KO_COLD_R_GROWTH_POC;
        let geometry = spec.choice_geometry.unwrap();
        let load_base = 0x0020_9000u32;
        let target_a = spec.growth_offset;
        let target_b = target_a + spec.growth_original_len;
        let mut seq = vec![0u8; spec.original_size as usize];
        seq[geometry.block_offset..geometry.block_offset + 4]
            .copy_from_slice(&0x8402_0032u32.to_be_bytes());
        seq[geometry.block_offset + 0x0C..geometry.block_offset + 0x18].copy_from_slice(&[
            0x84, 0x04, 0x00, 0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        for (relative, target) in [
            (0x04, 0x40usize),
            (0x18, target_a),
            (0x28, target_b),
            (0x6C, 0x8C),
            (0x70, 0x90),
            (0x74, 0x120),
        ] {
            seq[geometry.block_offset + relative..geometry.block_offset + relative + 4]
                .copy_from_slice(&(load_base + target as u32).to_be_bytes());
        }
        for (relative, value) in [
            (0x58, geometry.original_x),
            (0x80, geometry.original_width),
            (0x82, geometry.height),
            (0x94, geometry.original_width),
            (0x96, geometry.height),
        ] {
            seq[geometry.block_offset + relative..geometry.block_offset + relative + 2]
                .copy_from_slice(&value.to_be_bytes());
        }
        let original_target = [
            0x05, 0x12, 0x05, 0x12, 0x05, 0x2A, 0x09, 0x2A, 0x05, 0x94, 0x05, 0x9A, 0xFF,
            0x00,
        ];
        let original_sibling = [
            0x05, 0x8A, 0x05, 0x86, 0x05, 0x24, 0x05, 0x08, 0x05, 0x0E, 0x05, 0x9A, 0xFF,
            0x00,
        ];
        seq[target_a..target_a + original_target.len()].copy_from_slice(&original_target);
        seq[target_b..target_b + original_sibling.len()].copy_from_slice(&original_sibling);

        let charmap = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
        let mut table = text::GlyphTable::from_charmap_json(&charmap).unwrap();
        for (index, ch) in "여기에 들어갈게그만둘게나가고픕니다!".chars().enumerate() {
            if table.encode_char(ch).is_none() {
                table.add_mapping(0x7000 + index as u16, ch);
            }
        }
        let target_tokens = text::parse_ko_tokens("여기에 들어갈게{ctrl:FF00}").unwrap();
        let sibling_tokens = text::parse_ko_tokens("그만둘게{ctrl:FF00}").unwrap();
        let patches = [
            text::PatchEntry {
                offset: target_a,
                orig_len: original_target.len(),
                tokens: target_tokens,
                entry_id: "SCENE1R_SEQ_E062".to_string(),
                replacements: None,
                no_pad: true,
                preserve_full: false,
            },
            text::PatchEntry {
                offset: target_b,
                orig_len: original_sibling.len(),
                tokens: sibling_tokens.clone(),
                entry_id: "SCENE1R_SEQ_E063".to_string(),
                replacements: None,
                no_pad: true,
                preserve_full: false,
            },
        ];

        let (patched, warnings, _, _) =
            build_seq_growth_poc_on_translated_base(&seq, &patches, &table, spec).unwrap();
        let encoded_sibling = text::encode_tokens(&sibling_tokens, &table).unwrap();

        assert!(warnings.is_empty());
        assert_eq!(
            &patched[target_b..target_b + encoded_sibling.len()],
            encoded_sibling.as_slice()
        );
        assert_ne!(
            &patched[target_b..target_b + original_sibling.len()],
            original_sibling.as_slice()
        );
        assert_eq!(
            &patched[geometry.block_offset + 0x18..geometry.block_offset + 0x1C],
            &(load_base + (patched.len() - spec.growth_bytes) as u32).to_be_bytes()
        );
        assert!(patched.ends_with(&0xFF00u16.to_be_bytes()));
    }

    #[test]
    fn choice_geometry_patch_is_idempotent_and_rejects_mixed_state() {
        let geometry = STAGE_KO_COLD_R_GROWTH_POC.choice_geometry.unwrap();
        let mut seq = vec![0u8; geometry.block_offset + 0x98];
        seq[geometry.block_offset..geometry.block_offset + 4]
            .copy_from_slice(&0x8402_0032u32.to_be_bytes());
        for (relative, value) in [
            (0x58, geometry.original_x),
            (0x80, geometry.original_width),
            (0x82, geometry.height),
            (0x94, geometry.original_width),
            (0x96, geometry.height),
        ] {
            seq[geometry.block_offset + relative..geometry.block_offset + relative + 2]
                .copy_from_slice(&value.to_be_bytes());
        }

        let mut viewport_adjusted = seq.clone();
        viewport_adjusted[geometry.block_offset + 0x58..geometry.block_offset + 0x5A]
            .copy_from_slice(&(SEQ_CHOICE_VISIBLE_RIGHT - geometry.original_width).to_be_bytes());
        patch_choice_geometry(&mut viewport_adjusted, geometry).unwrap();

        patch_choice_geometry(&mut seq, geometry).unwrap();
        assert_eq!(seq, viewport_adjusted);
        let expanded = seq.clone();
        patch_choice_geometry(&mut seq, geometry).unwrap();
        assert_eq!(seq, expanded);

        seq[geometry.block_offset + 0x80..geometry.block_offset + 0x82]
            .copy_from_slice(&geometry.original_width.to_be_bytes());
        let error = patch_choice_geometry(&mut seq, geometry).unwrap_err();
        assert!(error
            .to_string()
            .contains("원본/viewport 조정/확장 어느 상태와도 일치하지 않음"));
    }

    #[test]
    fn growth_diagnostic_rejects_missing_or_drifted_target_translation() {
        let spec = &STAGE_KO_COLD_R_GROWTH_POC;
        let seq = vec![0u8; spec.original_size as usize];
        let charmap = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
        let table = text::GlyphTable::from_charmap_json(&charmap).unwrap();

        let error =
            build_seq_growth_poc_on_translated_base(&seq, &[], &table, spec).unwrap_err();
        assert!(error.to_string().contains("번역 엔트리 수 불일치: 0"));

        let drifted = text::PatchEntry {
            offset: spec.growth_offset,
            orig_len: spec.growth_original_len + 2,
            tokens: text::parse_ko_tokens("가{ctrl:FF00}").unwrap(),
            entry_id: "SCENE1R_SEQ_E062".to_string(),
            replacements: None,
            no_pad: true,
            preserve_full: false,
        };
        let error =
            build_seq_growth_poc_on_translated_base(&seq, &[drifted], &table, spec).unwrap_err();
        assert!(error.to_string().contains("성장 진단 대상 길이 drift"));
    }

    #[test]
    fn rejects_runtime_font_poc_until_a_safe_hook_is_proven() {
        assert!(reject_unproven_runtime_font_poc(false).is_ok());
        let error = reject_unproven_runtime_font_poc(true).unwrap_err();
        assert!(error.to_string().contains("0x0602F144"));
    }

    fn overflow_test_frequencies() -> HashMap<char, usize> {
        (0..828)
            .map(|index| (char::from_u32(0xAC00 + index as u32).unwrap(), 828 - index))
            .collect()
    }

    fn overflow_test_spec() -> OverflowGlyphCacheSpec {
        let max_slots = korean::RECLAIMABLE_SLOTS.len() + korean::ZONE_B_16X16_SLOTS.len();
        let hot_capacity = max_slots - OVERFLOW_GLYPH_CACHE_SLOTS;
        OverflowGlyphCacheSpec {
            cold_chars: (0..64)
                .map(|index| char::from_u32(0xAC00 + hot_capacity as u32 + index).unwrap())
                .collect(),
            cache_tile_codes: overflow_glyph_cache_tile_codes().unwrap(),
        }
    }

    #[test]
    fn overflow_plan_reserves_64_position_slots_and_assigns_cold_virtual_codes() {
        let charmap_json = std::fs::read_to_string("assets/font16b_charmap.json").unwrap();
        let base = text::GlyphTable::from_charmap_json(&charmap_json).unwrap();
        let frequencies = overflow_test_frequencies();

        let plan = build_overflow_glyph_cache_table(&base, &frequencies).unwrap();
        let hot_capacity = 828 - OVERFLOW_GLYPH_CACHE_SLOTS;
        let first_cold = char::from_u32(0xAC00 + hot_capacity as u32).unwrap();

        assert_eq!(plan.mappings.len(), hot_capacity);
        assert_eq!(plan.spec.cold_chars.len(), 64);
        assert_eq!(plan.spec.cache_tile_codes.len(), 64);
        assert_eq!(
            plan.table.encode_char(first_cold),
            Some(OVERFLOW_GLYPH_VIRTUAL_CODE)
        );
        assert_eq!(
            plan.spec.cache_tile_codes[0],
            korean::zone_c_tile_code(OVERFLOW_GLYPH_CACHE_ZONE_C_START)
        );
        let hot_codes: HashSet<u16> = plan.mappings.iter().map(|&(_, code)| code).collect();
        assert!(
            plan.spec
                .cache_tile_codes
                .iter()
                .all(|code| !hot_codes.contains(code))
        );
        assert_eq!(
            &plan.spec.cache_tile_codes[..32],
            &(0..32)
                .map(|slot| korean::zone_c_tile_code(OVERFLOW_GLYPH_CACHE_ZONE_C_START + slot))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            plan.spec.cache_tile_codes[32],
            korean::zone_c_tile_code(OVERFLOW_GLYPH_CACHE_ZONE_C_START + 32)
        );
    }

    #[test]
    fn overflow_cold_catalog_has_256_unique_hangul_glyphs() {
        let spec = overflow_test_spec();
        let chars = overflow_glyph_catalog_chars(&spec);
        let unique: HashSet<char> = chars.iter().copied().collect();

        assert_eq!(chars.len(), OVERFLOW_GLYPH_COLD_STORAGE_SLOTS);
        assert_eq!(unique.len(), OVERFLOW_GLYPH_COLD_STORAGE_SLOTS);
        assert_eq!(
            &chars[OVERFLOW_GLYPH_COLD_RESERVED_PREFIX_SLOTS
                ..OVERFLOW_GLYPH_COLD_RESERVED_PREFIX_SLOTS + spec.cold_chars.len()],
            &spec.cold_chars,
        );
        assert!(chars.iter().all(|ch| ('가'..='힣').contains(ch)));
    }

    #[test]
    fn installs_full_overflow_cold_catalog_at_vdp2_unaddressable_window() {
        let mut font16b = vec![0xAA; 0x1FF00];
        let spec = overflow_test_spec();
        let catalog: Vec<_> = overflow_glyph_catalog_chars(&spec)
            .into_iter()
            .enumerate()
            .map(|(index, ch)| (ch, [index as u8; OVERFLOW_GLYPH_BYTES]))
            .collect();

        install_overflow_glyph_cold_catalog(&mut font16b, &catalog).unwrap();

        assert_eq!(font16b.len(), 0x28000);
        assert!(font16b[0x1FF00..0x20000].iter().all(|&byte| byte == 0));
        assert!(font16b[0x20000..0x20080].iter().all(|&byte| byte == 0));
        assert!(font16b[0x27F80..0x28000].iter().all(|&byte| byte == 0xFF));
    }

    #[test]
    fn installs_bank_replica_helper_in_reserved_final_catalog_slot() {
        let mut font16b = vec![0; OVERFLOW_GLYPH_COLD_END];
        let spec = overflow_test_spec();

        install_overflow_glyph_replica_helper(&mut font16b, &spec).unwrap();

        let helper = build_overflow_glyph_replica_helper().unwrap();
        assert_eq!(OVERFLOW_GLYPH_REPLICA_COPY_LONGS, 0x2000);
        assert_eq!(helper.len(), OVERFLOW_GLYPH_BYTES);
        assert_eq!(
            &font16b[OVERFLOW_GLYPH_REPLICA_HELPER_OFFSET..OVERFLOW_GLYPH_COLD_END],
            helper,
        );
        for literal in [
            VDP2_MPOFN_ADDR,
            VDP2_FONT_BASE_ADDR + OVERFLOW_GLYPH_COLD_OFFSET as u32,
            VDP2_FONT_BASE_ADDR
                + OVERFLOW_GLYPH_BANK_STRIDE
                + OVERFLOW_GLYPH_COLD_OFFSET as u32,
            OVERFLOW_GLYPH_REPLICA_COPY_LONGS,
            MEMCPY_ADDR,
            OVERFLOW_GLYPH_RELOCATED_MARKER_ADDR,
        ] {
            assert!(
                helper
                    .windows(4)
                    .any(|window| window == literal.to_be_bytes())
            );
        }
        assert_eq!(
            &helper[OVERFLOW_GLYPH_REPLICA_HELPER_SIZE - 8..],
            b"OGC1BANK",
        );
        let instruction_at = |index: usize| {
            let start = index * 2;
            sh2::decode_word(u16::from_be_bytes(
                helper[start..start + 2].try_into().unwrap(),
            ))
            .unwrap()
        };
        assert_eq!(
            instruction_at(5),
            Sh2::Bf {
                disp: branch_disp8(
                    OVERFLOW_GLYPH_REPLICA_HELPER_ADDR + 5 * 2,
                    OVERFLOW_GLYPH_REPLICA_HELPER_ADDR + 18 * 2,
                )
                .unwrap(),
            },
            "MPOFN 조건 불일치는 SetT를 건너뛰어 T=0을 반환해야 한다"
        );
        assert_eq!(instruction_at(17), Sh2::SetT);
        assert_eq!(instruction_at(18), Sh2::LdsLPr { rm: Reg::SP });
    }

    #[test]
    fn menu_external_continuation_uses_only_catalog_slots_after_active_cold_glyphs() {
        let spec = overflow_test_spec();
        let target = menu_external_continuation_target(&spec).unwrap();
        let plan = text::SeqMenuExternalContinuation {
            target_address: target,
            bytes: vec![0x5A; OVERFLOW_GLYPH_BYTES + 2],
        };
        let mut font16b = vec![0xA5; OVERFLOW_GLYPH_COLD_END];

        let reserved_slots =
            install_menu_external_continuation(&mut font16b, &spec, &plan).unwrap();

        let start = (target - VDP2_FONT_BASE_ADDR) as usize;
        assert_eq!(reserved_slots, 2);
        assert_eq!(
            &font16b[start..start + plan.bytes.len()],
            plan.bytes.as_slice()
        );
        assert!(
            font16b[start + plan.bytes.len()..start + 2 * OVERFLOW_GLYPH_BYTES]
                .iter()
                .all(|&byte| byte == 0)
        );
        assert_eq!(font16b[start - 1], 0xA5);
        assert_eq!(font16b[start + 2 * OVERFLOW_GLYPH_BYTES], 0xA5);
    }

    #[test]
    fn menu_external_continuation_rejects_cold_catalog_overlap() {
        let spec = overflow_test_spec();
        let free_slots = OVERFLOW_GLYPH_COLD_CAPACITY - spec.cold_chars.len();
        let plan = text::SeqMenuExternalContinuation {
            target_address: menu_external_continuation_target(&spec).unwrap(),
            bytes: vec![0x5A; free_slots * OVERFLOW_GLYPH_BYTES + 2],
        };
        let mut font16b = vec![0xA5; OVERFLOW_GLYPH_COLD_END];
        let before = font16b.clone();

        let error =
            install_menu_external_continuation(&mut font16b, &spec, &plan).unwrap_err();

        assert!(error.to_string().contains("cold catalog 여유를 초과함"));
        assert_eq!(font16b, before);
    }

    #[test]
    fn menu_ff01_bank_wrapper_preserves_original_decode_and_guards_upper_replica() {
        let plan = text::SeqMenuExternalContinuation {
            target_address: VDP2_FONT_BASE_ADDR + 0x24980,
            bytes: vec![0x5A; 0x1234],
        };
        let wrapper = build_menu_ff01_bank_wrapper(&plan).unwrap();
        let instruction_at = |index: usize| {
            let start = index * 2;
            sh2::decode_word(u16::from_be_bytes(
                wrapper[start..start + 2].try_into().unwrap(),
            ))
            .unwrap()
        };

        assert_eq!(wrapper.len(), MENU_FF01_BANK_WRAPPER_STORAGE_SIZE);
        assert_eq!(
            instruction_at(0),
            Sh2::MovLStorePreDec {
                rm: Reg::R0,
                rn: Reg::SP,
            }
        );
        assert_eq!(
            instruction_at(5),
            Sh2::MovWLoadPostInc {
                rm: Reg::R1,
                rn: Reg::R2,
            }
        );
        assert_eq!(instruction_at(7), Sh2::Shll16 { rn: Reg::R2 });
        assert!(matches!(instruction_at(12), Sh2::Bf { .. }));
        assert!(matches!(instruction_at(15), Sh2::Bt { .. }));
        assert!(matches!(instruction_at(20), Sh2::Bf { .. }));
        assert!(matches!(instruction_at(24), Sh2::Bf { .. }));
        assert_eq!(
            instruction_at(26),
            Sh2::Add {
                rm: Reg::R1,
                rn: Reg::R2,
            }
        );
        assert_eq!(instruction_at(30), Sh2::Rts);
        for literal in [
            MENU_TEXT_POINTER_GLOBAL_ADDR,
            plan.target_address,
            plan.target_address + plan.bytes.len() as u32,
            OVERFLOW_GLYPH_RELOCATED_MARKER_ADDR,
            OVERFLOW_GLYPH_BANK_MARKER_WORDS[0],
            OVERFLOW_GLYPH_BANK_MARKER_WORDS[1],
            OVERFLOW_GLYPH_BANK_STRIDE,
        ] {
            assert!(
                wrapper
                    .windows(4)
                    .any(|window| window == literal.to_be_bytes())
            );
        }
    }

    fn seed_menu_ff01_hook_fixture() -> Vec<u8> {
        let last_dispatch_addr = MENU_FF01_RECLAIMED_CONTROL_DISPATCHES
            .last()
            .unwrap()
            .0;
        let len = (last_dispatch_addr - MAIN_BIN_LOAD_ADDR) as usize + 4;
        let mut bin = vec![0xA5; len];
        let dispatch_offset = (MENU_FF01_DISPATCH_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        bin[dispatch_offset..dispatch_offset + 4]
            .copy_from_slice(&MENU_FF01_HANDLER_ADDR.to_be_bytes());
        for (dispatch_addr, handler_addr) in MENU_FF01_RECLAIMED_CONTROL_DISPATCHES {
            let offset = (dispatch_addr - MAIN_BIN_LOAD_ADDR) as usize;
            bin[offset..offset + 4].copy_from_slice(&handler_addr.to_be_bytes());
        }
        let wrapper_offset = (MENU_FF01_BANK_WRAPPER_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        let original_storage = MENU_FF01_RECLAIMED_HANDLER_WORDS
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>();
        bin[wrapper_offset..wrapper_offset + MENU_FF01_BANK_WRAPPER_STORAGE_SIZE]
            .copy_from_slice(&original_storage);
        bin
    }

    #[test]
    fn menu_ff01_hook_rewrites_only_verified_dispatch_and_persistent_handler_island() {
        let plan = text::SeqMenuExternalContinuation {
            target_address: VDP2_FONT_BASE_ADDR + 0x24980,
            bytes: vec![0x5A; 0x20],
        };
        let mut bin = seed_menu_ff01_hook_fixture();
        let dispatch_offset = (MENU_FF01_DISPATCH_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        let wrapper_offset = (MENU_FF01_BANK_WRAPPER_ADDR - MAIN_BIN_LOAD_ADDR) as usize;

        patch_menu_ff01_bank_wrapper(&mut bin, &plan).unwrap();

        assert_eq!(
            &bin[dispatch_offset..dispatch_offset + 4],
            &MENU_FF01_BANK_WRAPPER_ADDR.to_be_bytes()
        );
        assert_eq!(
            &bin[wrapper_offset..wrapper_offset + MENU_FF01_BANK_WRAPPER_STORAGE_SIZE],
            build_menu_ff01_bank_wrapper(&plan).unwrap().as_slice()
        );
        for (dispatch_addr, _) in MENU_FF01_RECLAIMED_CONTROL_DISPATCHES {
            let offset = (dispatch_addr - MAIN_BIN_LOAD_ADDR) as usize;
            assert_eq!(
                &bin[offset..offset + 4],
                &MENU_UNSUPPORTED_CONTROL_HANDLER_ADDR.to_be_bytes()
            );
        }
        assert_eq!(bin[wrapper_offset - 1], 0xA5);
        assert_eq!(
            bin[wrapper_offset + MENU_FF01_BANK_WRAPPER_STORAGE_SIZE],
            0xA5
        );
    }

    #[test]
    fn menu_ff01_hook_source_mismatch_is_atomic() {
        let plan = text::SeqMenuExternalContinuation {
            target_address: VDP2_FONT_BASE_ADDR + 0x24980,
            bytes: vec![0x5A; 0x20],
        };
        let dispatch_offset = (MENU_FF01_DISPATCH_ADDR - MAIN_BIN_LOAD_ADDR) as usize;
        let wrapper_offset = (MENU_FF01_BANK_WRAPPER_ADDR - MAIN_BIN_LOAD_ADDR) as usize;

        let mut wrong_island = seed_menu_ff01_hook_fixture();
        wrong_island[wrapper_offset + 7] ^= 1;
        let before = wrong_island.clone();
        let error = patch_menu_ff01_bank_wrapper(&mut wrong_island, &plan).unwrap_err();
        assert!(error.to_string().contains("handler island 원본 불일치"));
        assert_eq!(wrong_island, before);

        let mut wrong_dispatch = seed_menu_ff01_hook_fixture();
        wrong_dispatch[dispatch_offset..dispatch_offset + 4]
            .copy_from_slice(&0x0600_0000u32.to_be_bytes());
        let before = wrong_dispatch.clone();
        let error = patch_menu_ff01_bank_wrapper(&mut wrong_dispatch, &plan).unwrap_err();
        assert!(error.to_string().contains("dispatch 원본 불일치"));
        assert_eq!(wrong_dispatch, before);

        let mut wrong_reclaimed_dispatch = seed_menu_ff01_hook_fixture();
        let reclaimed_offset =
            (MENU_FF01_RECLAIMED_CONTROL_DISPATCHES[1].0 - MAIN_BIN_LOAD_ADDR) as usize;
        wrong_reclaimed_dispatch[reclaimed_offset..reclaimed_offset + 4]
            .copy_from_slice(&0x0600_0000u32.to_be_bytes());
        let before = wrong_reclaimed_dispatch.clone();
        let error =
            patch_menu_ff01_bank_wrapper(&mut wrong_reclaimed_dispatch, &plan).unwrap_err();
        assert!(error.to_string().contains("회수 제어 dispatch 원본 불일치"));
        assert_eq!(wrong_reclaimed_dispatch, before);
    }

    #[test]
    fn reclaimed_menu_controls_reject_translation_consumers() {
        let mut groups = HashMap::new();
        groups.insert(
            "MENU.SEQ".to_string(),
            vec![text::PatchEntry {
                offset: 0,
                orig_len: 4,
                tokens: vec![text::TextToken::Ctrl(vec![0xFF16, 0x0000])],
                entry_id: "MENU_SEQ_E000".to_string(),
                replacements: None,
                no_pad: false,
                preserve_full: false,
            }],
        );
        let scan = text::ScanResult {
            groups,
            file_count: 1,
            entry_count: 1,
        };

        let error = validate_menu_ff01_reclaimed_control_inventory(&[&scan]).unwrap_err();

        assert!(error.to_string().contains("MENU.SEQ#MENU_SEQ_E000:0xFF16"));
    }

    #[test]
    fn reclaimed_menu_controls_allow_unrelated_translation_controls() {
        let mut groups = HashMap::new();
        groups.insert(
            "MENU.SEQ".to_string(),
            vec![text::PatchEntry {
                offset: 0,
                orig_len: 4,
                tokens: vec![text::TextToken::Ctrl(vec![0xFF15, 0x0000])],
                entry_id: "MENU_SEQ_E000".to_string(),
                replacements: None,
                no_pad: false,
                preserve_full: false,
            }],
        );
        let scan = text::ScanResult {
            groups,
            file_count: 1,
            entry_count: 1,
        };

        validate_menu_ff01_reclaimed_control_inventory(&[&scan]).unwrap();
    }

    #[test]
    fn reclaimed_menu_controls_reject_source_raw_consumers() {
        let source = serde_json::json!({
            "entries": [
                {"id": "MENU_SEQ_E000", "raw_hex": "00 01 FF 18"},
                {"offset": "0x20", "raw_hex": "FF 17"}
            ]
        });

        let error = validate_menu_ff01_reclaimed_source_documents(&[("fixture.json", &source)])
            .unwrap_err();

        assert!(error.to_string().contains("fixture.json#MENU_SEQ_E000:0xFF18"));
        assert!(error.to_string().contains("fixture.json#0x20:0xFF17"));
    }

    #[test]
    fn reclaimed_menu_controls_count_safe_source_entries() {
        let source = serde_json::json!({
            "entries": [
                {"id": "MENU_SEQ_E000", "raw_hex": "00 01 FF 15"},
                {"id": "MENU_SEQ_E001", "raw_hex": "FF 19 00 00"}
            ]
        });

        let entry_count =
            validate_menu_ff01_reclaimed_source_documents(&[("fixture.json", &source)]).unwrap();

        assert_eq!(entry_count, 2);
    }

    #[test]
    fn installs_overflow_wrapper_in_font_alignment_padding() {
        let mut font16b = vec![0xAA; OVERFLOW_GLYPH_WRAPPER_OFFSET];
        let spec = overflow_test_spec();
        let catalog: Vec<_> = overflow_glyph_catalog_chars(&spec)
            .into_iter()
            .enumerate()
            .map(|(index, ch)| (ch, [index as u8; OVERFLOW_GLYPH_BYTES]))
            .collect();
        install_overflow_glyph_cold_catalog(&mut font16b, &catalog).unwrap();
        let cold_before = font16b[OVERFLOW_GLYPH_COLD_OFFSET..].to_vec();

        install_overflow_glyph_wrapper(&mut font16b, &spec).unwrap();

        let wrapper = build_overflow_glyph_wrapper(&spec).unwrap();
        assert_eq!(
            &font16b[OVERFLOW_GLYPH_WRAPPER_OFFSET
                ..OVERFLOW_GLYPH_WRAPPER_OFFSET + OVERFLOW_GLYPH_WRAPPER_SIZE],
            wrapper,
        );
        assert!(
            font16b[OVERFLOW_GLYPH_WRAPPER_OFFSET + OVERFLOW_GLYPH_WRAPPER_SIZE
                ..OVERFLOW_GLYPH_BANK_MARKER_OFFSET]
                .iter()
                .all(|&byte| byte == 0)
        );
        assert_eq!(
            &font16b[OVERFLOW_GLYPH_BANK_MARKER_OFFSET
                ..OVERFLOW_GLYPH_BANK_MARKER_OFFSET + 8],
            &[
                0x4F, 0x47, 0x43, 0x31, 0x42, 0x41, 0x4E, 0x4B,
            ]
        );
        assert!(
            font16b[OVERFLOW_GLYPH_BANK_MARKER_OFFSET + 8..OVERFLOW_GLYPH_COLD_OFFSET]
                .iter()
                .all(|&byte| byte == 0)
        );
        assert_eq!(&font16b[OVERFLOW_GLYPH_COLD_OFFSET..], cold_before);
    }

    #[test]
    fn overflow_wrapper_selects_source_and_derives_planned_nbg2_destination_bank() {
        let spec = overflow_test_spec();

        let wrapper = build_overflow_glyph_wrapper(&spec).unwrap();

        assert_eq!(wrapper.len(), OVERFLOW_GLYPH_WRAPPER_SIZE);
        assert_eq!(crc32fast::hash(&wrapper), 0x9EAB_79B3);
        assert_eq!(
            &wrapper[..8],
            &[0x4F, 0x22, 0x2F, 0x86, 0x2F, 0x96, 0x2F, 0xA6]
        );
        for literal in [
            VDP2_FONT_BASE_ADDR + OVERFLOW_GLYPH_COLD_ACTIVE_OFFSET as u32,
            u32::from(korean::zone_c_tile_code(OVERFLOW_GLYPH_CACHE_ZONE_C_START)),
            VDP2_FONT_BASE_ADDR,
            MEMCPY_ADDR,
            PND_WRITER_ADDR,
            OVERFLOW_GLYPH_RELOCATED_MARKER_ADDR,
            OVERFLOW_GLYPH_BANK_MARKER_WORDS[0],
            OVERFLOW_GLYPH_BANK_MARKER_WORDS[1],
            VDP2_FONT_BASE_ADDR
                + OVERFLOW_GLYPH_BANK_STRIDE
                + OVERFLOW_GLYPH_COLD_ACTIVE_OFFSET as u32,
            OVERFLOW_GLYPH_REPLICA_HELPER_SENTINEL_ADDR,
            OVERFLOW_GLYPH_REPLICA_HELPER_ADDR,
            VDP2_PNCN2_SHADOW_ADDR,
        ] {
            assert!(
                wrapper
                    .windows(4)
                    .any(|window| window == literal.to_be_bytes())
            );
        }
        assert!(
            !wrapper
                .windows(4)
                .any(|window| window == 0x25F8_0034u32.to_be_bytes()),
            "hardware PNCN2는 renderer 시점에 이전 장면 값일 수 있다"
        );
        let instruction_at = |index: usize| {
            let start = index * 2;
            sh2::decode_word(u16::from_be_bytes(
                wrapper[start..start + 2].try_into().unwrap(),
            ))
            .unwrap()
        };
        assert!(matches!(
            instruction_at(5),
            Sh2::MovLPcRel { rn: Reg::R10, .. }
        ));
        let instruction_addr =
            |index: usize| OVERFLOW_GLYPH_WRAPPER_ADDR + (index * 2) as u32;
        assert_eq!(
            instruction_at(10),
            Sh2::Bf {
                disp: branch_disp8(instruction_addr(10), instruction_addr(15)).unwrap(),
            },
            "상단 marker word0 불일치는 helper 검사로 가야 한다"
        );
        assert_eq!(
            instruction_at(14),
            Sh2::Bt {
                disp: branch_disp8(instruction_addr(14), instruction_addr(28)).unwrap(),
            },
            "상단 marker가 유효하면 기존 상단 catalog를 선택해야 한다"
        );
        for index in [19usize, 23] {
            assert_eq!(
                instruction_at(index),
                Sh2::Bf {
                    disp: branch_disp8(instruction_addr(index), instruction_addr(29)).unwrap(),
                },
                "helper sentinel이 없으면 기본 하단 catalog를 유지해야 한다"
            );
        }
        assert_eq!(
            instruction_at(25),
            Sh2::Jsr { rm: Reg::R0 },
            "유효한 helper sentinel 뒤에만 replica helper를 호출해야 한다"
        );
        assert_eq!(instruction_at(26), Sh2::Nop);
        assert_eq!(
            instruction_at(27),
            Sh2::Bf {
                disp: branch_disp8(instruction_addr(27), instruction_addr(29)).unwrap(),
            },
            "helper가 T=0을 반환하면 기본 하단 catalog를 유지해야 한다"
        );
        assert!(matches!(
            instruction_at(28),
            Sh2::MovLPcRel { rn: Reg::R10, .. }
        ));
        assert!(matches!(instruction_at(38), Sh2::Bf { .. }));
        assert!(matches!(instruction_at(60), Sh2::Bt { .. }));
        assert!(matches!(
            instruction_at(69),
            Sh2::MovLPcRel { rn: Reg::R2, .. }
        ));
        assert_eq!(
            instruction_at(70),
            Sh2::MovWLoad {
                rm: Reg::R2,
                rn: Reg::R0,
            }
        );
        assert_eq!(
            instruction_at(71),
            Sh2::AndImm {
                imm: VDP2_NBG2_AUX_CHAR_BASE_MASK,
            }
        );
        assert_eq!(instruction_at(72), Sh2::Shll16 { rn: Reg::R0 });
        assert_eq!(instruction_at(73), Sh2::Shlr { rn: Reg::R0 });
        assert_eq!(
            instruction_at(74),
            Sh2::Add {
                rm: Reg::R0,
                rn: Reg::R9,
            }
        );
        assert!(matches!(
            instruction_at(75),
            Sh2::MovLPcRel { rn: Reg::R3, .. }
        ));
        assert_eq!(
            instruction_at(76),
            Sh2::Add {
                rm: Reg::R3,
                rn: Reg::R9,
            }
        );
    }

    #[test]
    fn overflow_hook_rewrites_only_verified_pnd_writer_literals() {
        let len = (PND_WRITER_LITERAL_ADDRS
            .iter()
            .copied()
            .max()
            .unwrap()
            - MAIN_BIN_LOAD_ADDR) as usize
            + 4;
        let mut bin = vec![0xA5; len];
        for address in PND_WRITER_LITERAL_ADDRS {
            let offset = (address - MAIN_BIN_LOAD_ADDR) as usize;
            bin[offset..offset + 4].copy_from_slice(&PND_WRITER_ADDR.to_be_bytes());
        }

        patch_overflow_glyph_cache_hook(&mut bin).unwrap();

        for address in PND_WRITER_LITERAL_ADDRS {
            let offset = (address - MAIN_BIN_LOAD_ADDR) as usize;
            assert_eq!(
                &bin[offset..offset + 4],
                &OVERFLOW_GLYPH_WRAPPER_ADDR.to_be_bytes()
            );
        }
    }

    #[test]
    fn overflow_hook_source_mismatch_is_atomic() {
        let len = (PND_WRITER_LITERAL_ADDRS
            .iter()
            .copied()
            .max()
            .unwrap()
            - MAIN_BIN_LOAD_ADDR) as usize
            + 4;
        let mut bin = vec![0xA5; len];
        for address in PND_WRITER_LITERAL_ADDRS {
            let offset = (address - MAIN_BIN_LOAD_ADDR) as usize;
            bin[offset..offset + 4].copy_from_slice(&PND_WRITER_ADDR.to_be_bytes());
        }
        let bad_address = PND_WRITER_LITERAL_ADDRS[2];
        let bad_offset = (bad_address - MAIN_BIN_LOAD_ADDR) as usize;
        bin[bad_offset..bad_offset + 4].copy_from_slice(&0xDEAD_BEEFu32.to_be_bytes());
        let before = bin.clone();

        let error = patch_overflow_glyph_cache_hook(&mut bin).unwrap_err();

        assert!(error.to_string().contains("PND writer literal 불일치"));
        assert_eq!(bin, before);
    }

    #[test]
    fn overflow_hook_rejects_unclassified_consumer_atomically() {
        let extra_address = PND_WRITER_LITERAL_ADDRS.iter().copied().max().unwrap() + 8;
        let len = (extra_address - MAIN_BIN_LOAD_ADDR) as usize + 4;
        let mut bin = vec![0xA5; len];
        for address in PND_WRITER_LITERAL_ADDRS {
            let offset = (address - MAIN_BIN_LOAD_ADDR) as usize;
            bin[offset..offset + 4].copy_from_slice(&PND_WRITER_ADDR.to_be_bytes());
        }
        let extra_offset = (extra_address - MAIN_BIN_LOAD_ADDR) as usize;
        bin[extra_offset..extra_offset + 4].copy_from_slice(&PND_WRITER_ADDR.to_be_bytes());
        let before = bin.clone();

        let error = patch_overflow_glyph_cache_hook(&mut bin).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("PND writer consumer inventory 불일치")
        );
        assert_eq!(bin, before);
    }

    #[test]
    fn overflow_stress_replaces_only_open_a_p000_with_51_cold_glyphs() {
        let spec = overflow_test_spec();
        let original = text::parse_ko_tokens("원문{ctrl:FF00}").unwrap();
        let untouched = text::parse_ko_tokens("유지{ctrl:FF00}").unwrap();
        let mut scan = text::ScanResult {
            groups: HashMap::from([(
                "OPEN_A.MES".to_string(),
                vec![
                    text::PatchEntry {
                        offset: 0,
                        orig_len: 2,
                        tokens: original,
                        entry_id: "OPEN_A_MES_P000".to_string(),
                        replacements: None,
                        no_pad: false,
                        preserve_full: false,
                    },
                    text::PatchEntry {
                        offset: 2,
                        orig_len: 2,
                        tokens: untouched.clone(),
                        entry_id: "OPEN_A_MES_P001".to_string(),
                        replacements: None,
                        no_pad: false,
                        preserve_full: false,
                    },
                ],
            )]),
            file_count: 1,
            entry_count: 2,
        };

        let diagnostic = install_overflow_glyph_stress(&mut scan, &spec).unwrap();
        let chars: Vec<char> = diagnostic.chars().collect();
        let unique: HashSet<char> = chars.iter().copied().collect();
        let lines: Vec<String> = chars
            .chunks(17)
            .map(|chunk| chunk.iter().collect())
            .collect();
        let expected = format!(
            "{{ctrl:FF0F:3F2C}}{{ctrl:FF06:0020:00B0}}{}\n{}\n{}{{ctrl:FF00}}",
            lines[0], lines[1], lines[2],
        );
        let patches = &scan.groups["OPEN_A.MES"];

        assert_eq!(chars.len(), OVERFLOW_GLYPH_STRESS_CHARS);
        assert_eq!(unique.len(), OVERFLOW_GLYPH_STRESS_CHARS);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| line.chars().count() == 17));
        assert_eq!(patches[0].tokens, text::parse_ko_tokens(&expected).unwrap());
        assert_eq!(patches[1].tokens, untouched);
    }

    #[test]
    fn overflow_position_formula_is_collision_free_for_three_by_eighteen_box() {
        let slots: HashSet<usize> = (0..3)
            .flat_map(|row| (0..18).map(move |column| ((11 + row) * 22 + 2 + column) & 63))
            .collect();
        assert_eq!(slots.len(), 54);
    }
}

/// FONT16B.CEL: 한글 글리프 + 리렌더링 + Zone B 프리렌더 패치.
/// (glyph_count, rerender_count) 반환.
fn patch_fonts(
    cel_buf: &mut [u8],
    font: &fontdue::Font,
    charmap_json: &str,
    mappings: &[(char, u16)],
    glyph_size: f32,
) -> Result<(usize, usize)> {
    // Zone C 리렌더링 슬롯 준비
    let reclaimed_set: std::collections::HashSet<usize> =
        korean::RECLAIMABLE_SLOTS.iter().copied().collect();
    let rerender_slots: Vec<usize> = (1..=62)
        .chain(64..=97)
        .chain(std::iter::once(111))
        .filter(|s| !reclaimed_set.contains(s))
        .collect();
    let charmap_data: serde_json::Value = serde_json::from_str(charmap_json)?;
    let zc_chars = charmap_data["zone_c"]["chars"].as_array().unwrap();

    // 리렌더링 타일 데이터 미리 생성
    let mut rerender_patches: Vec<(usize, [u8; 128])> = Vec::new();
    for &slot in &rerender_slots {
        if let Some(ch_val) = zc_chars.get(slot)
            && let Some(ch_str) = ch_val.as_str()
        {
            if ch_str.is_empty() || ch_str == "□" {
                continue;
            }
            let chars: Vec<char> = ch_str.chars().collect();
            if chars.len() != 1 {
                continue;
            }
            let rerender_tiles = korean::generate_tiles(font, &[chars[0]], glyph_size);
            if let Some((_, tile_data)) = rerender_tiles.first() {
                rerender_patches.push((slot, *tile_data));
            }
        }
    }

    // 한글 글리프 렌더링 + 패치
    let assigned_chars: Vec<char> = mappings.iter().map(|&(ch, _)| ch).collect();
    let tiles = korean::generate_tiles(font, &assigned_chars, glyph_size);
    for ((ch, tile_data), &(_, tile_code)) in tiles.iter().zip(mappings.iter()) {
        korean::patch_font16b_at_tile(cel_buf, tile_code, tile_data)
            .with_context(|| format!("글리프 패치 실패: '{}' (tile 0x{:04X})", ch, tile_code))?;
    }

    // 리렌더링 슬롯 적용
    for &(slot, ref tile_data) in &rerender_patches {
        korean::patch_font16b_glyph(cel_buf, slot, tile_data)
            .with_context(|| format!("리렌더링 실패: slot {}", slot))?;
    }

    // Zone B 프리렌더 텍스트 패치: "ステータス" → "상태"
    // OCR B idx 300-307 = tile code 684-691 (상단) + 748-755 (하단)
    // 배치: 12px공백 | 상(16px) | 8px공백 | 태(16px) | 12px공백 = 64×16
    {
        let ui_chars = ['상', '태'];
        let ui_tiles = korean::generate_tiles(font, &ui_chars, glyph_size);
        // 64×16 4bpp 픽셀 버퍼 (각 바이트 = 2 픽셀, 배경 0xCC)
        let mut buf = vec![0xCCu8; 64 / 2 * 16];
        for (ci, (_ch, tile_data)) in ui_tiles.iter().enumerate() {
            let x_start = if ci == 0 { 12 } else { 36 };
            for qy in 0..2usize {
                for qx in 0..2usize {
                    let tile_idx = qy * 2 + qx;
                    let tile_off = tile_idx * 32;
                    for row in 0..8usize {
                        for col in 0..4usize {
                            let px_byte = tile_data[tile_off + row * 4 + col];
                            let buf_y = qy * 8 + row;
                            let buf_x = x_start + qx * 8 + col * 2;
                            let buf_idx = buf_y * 32 + buf_x / 2;
                            if buf_idx < buf.len() {
                                buf[buf_idx] = px_byte;
                            }
                        }
                    }
                }
            }
        }
        // 버퍼 → 8×8 타일: 상단 tile 684-691, 하단 tile 748-755
        for col in 0..8usize {
            let top_tile = 684 + col;
            let bot_tile = 748 + col;
            let mut top_data = [0xCCu8; 32];
            let mut bot_data = [0xCCu8; 32];
            for row in 0..8usize {
                for b in 0..4usize {
                    top_data[row * 4 + b] = buf[row * 32 + col * 4 + b];
                    bot_data[row * 4 + b] = buf[(row + 8) * 32 + col * 4 + b];
                }
            }
            let top_off = top_tile * korean::TILE_BYTES;
            let bot_off = bot_tile * korean::TILE_BYTES;
            cel_buf[top_off..top_off + 32].copy_from_slice(&top_data);
            cel_buf[bot_off..bot_off + 32].copy_from_slice(&bot_data);
        }
    }

    let glyph_count = tiles.len();
    let rerender_count = rerender_patches.len();
    Ok((glyph_count, rerender_count))
}

/// 빌드 실행
#[allow(clippy::too_many_arguments)]
pub fn cmd_build(
    rom: &Path,
    translations_dir: &Path,
    charmap_path: &Path,
    font_path: &Path,
    output: &Path,
    filter: Option<&str>,
    sprite_fonts_path: &Path,
    glyph_size: f32,
    runtime_font_poc: bool,
    overflow_glyph_cache: bool,
    overflow_glyph_cache_stress: bool,
    seq_growth_poc: bool,
    seq_growth_poc_target: Option<SeqGrowthPocTarget>,
    seq_growth_poc_stale_loader_size: bool,
) -> Result<()> {
    reject_unproven_runtime_font_poc(runtime_font_poc)?;
    ensure!(
        !overflow_glyph_cache_stress || overflow_glyph_cache,
        "--overflow-glyph-cache-stress는 --overflow-glyph-cache와 함께 사용해야 함"
    );
    ensure!(
        !seq_growth_poc_stale_loader_size || seq_growth_poc,
        "--seq-growth-poc-stale-loader-size는 --seq-growth-poc와 함께 사용해야 함"
    );
    ensure!(
        seq_growth_poc || seq_growth_poc_target.is_none(),
        "--seq-growth-poc-target은 --seq-growth-poc와 함께 사용해야 함"
    );
    ensure!(
        !matches!(
            seq_growth_poc_target,
            Some(
                SeqGrowthPocTarget::WakuKoCold
                    | SeqGrowthPocTarget::StageKoCold
                    | SeqGrowthPocTarget::StageKoColdR
            )
        ) || overflow_glyph_cache,
        "cold SEQ growth PoC target은 --overflow-glyph-cache와 함께 사용해야 함"
    );
    let seq_growth_spec = seq_growth_poc
        .then(|| seq_growth_poc_spec(seq_growth_poc_target.unwrap_or(SeqGrowthPocTarget::Fire)));
    // ===== Stage 1: 디스크 로드 =====
    eprintln!("[1/8] 디스크 로드...");
    let (disc, iso, _header) = pipeline::load_disc(rom)?;
    let mut tracked = TrackedDisc::new(disc);

    // ===== Stage 2: 번역 JSON 스캔 (MES + SEQ) =====
    eprintln!("[2/8] 번역 JSON 스캔...");
    let mut scan = text::scan_translations(translations_dir)?;
    eprintln!(
        "  MES: {} 파일, {} 엔트리, {} MES 대상",
        scan.file_count,
        scan.entry_count,
        scan.groups.len()
    );

    // 바이너리 번역 스캔 (공통 영역 — 루트 무관)
    let bin_dir = translations_dir
        .parent()
        .unwrap_or(translations_dir)
        .join("binary");
    let bin_scan = if bin_dir.is_dir() {
        text::scan_translations(&bin_dir)?
    } else {
        text::ScanResult {
            groups: HashMap::new(),
            file_count: 0,
            entry_count: 0,
        }
    };
    if bin_scan.entry_count > 0 {
        eprintln!(
            "  BIN: {} 파일, {} 엔트리, {} 대상",
            bin_scan.file_count,
            bin_scan.entry_count,
            bin_scan.groups.len()
        );
    }

    // SEQ 번역 스캔
    let seq_dir = translations_dir
        .parent()
        .unwrap_or(translations_dir)
        .join("seq");
    let mut seq_scan = if seq_dir.is_dir() {
        text::scan_translations(&seq_dir)?
    } else {
        text::ScanResult {
            groups: std::collections::HashMap::new(),
            file_count: 0,
            entry_count: 0,
        }
    };
    if seq_scan.entry_count > 0 {
        eprintln!(
            "  SEQ: {} 파일, {} 엔트리, {} SEQ 대상",
            seq_scan.file_count,
            seq_scan.entry_count,
            seq_scan.groups.len()
        );
    }
    validate_menu_ff01_reclaimed_control_inventory(&[&scan, &seq_scan, &bin_scan])?;
    let (source_files, source_entries) =
        validate_menu_ff01_reclaimed_source_inventory(&[translations_dir, &seq_dir, &bin_dir])?;
    eprintln!(
        "  MENU FF01 영구 handler island: FF16~FF18 번역 소비 0건, 원문 {source_files}파일/{source_entries}엔트리 소비 0건"
    );

    // MES 필터 적용
    if let Some(filter_str) = filter {
        let all_names: Vec<String> = scan.groups.keys().cloned().collect();
        let matched = text::filter_mes_names(&all_names, filter_str);
        if matched.is_empty() {
            eprintln!(
                "경고: 필터 '{}'에 매칭되는 MES 파일이 없습니다.",
                filter_str
            );
        } else {
            let matched_set: std::collections::HashSet<String> = matched.into_iter().collect();
            scan.groups.retain(|k, _| matched_set.contains(k));
            scan.entry_count = scan.groups.values().map(|v| v.len()).sum();
            eprintln!(
                "  MES 필터 적용: {} 대상, {} 엔트리",
                scan.groups.len(),
                scan.entry_count
            );
        }

        // SEQ 필터 적용
        let all_seq_names: Vec<String> = seq_scan.groups.keys().cloned().collect();
        let matched_seq = text::filter_mes_names(&all_seq_names, filter_str);
        if !matched_seq.is_empty() {
            let matched_set: std::collections::HashSet<String> = matched_seq.into_iter().collect();
            seq_scan.groups.retain(|k, _| matched_set.contains(k));
            seq_scan.entry_count = seq_scan.groups.values().map(|v| v.len()).sum();
            eprintln!(
                "  SEQ 필터 적용: {} 대상, {} 엔트리",
                seq_scan.groups.len(),
                seq_scan.entry_count
            );
        } else {
            seq_scan.groups.clear();
            seq_scan.entry_count = 0;
        }
    }

    if let Some(menu_patches) = seq_scan.groups.get_mut("MENU.SEQ") {
        let padded = pad_menu_settings_value_fields(menu_patches)?;
        eprintln!("  MENU 설정 값 stale-cell 방지 패딩: {padded}건");
    }

    let total_entries = scan.entry_count + seq_scan.entry_count + bin_scan.entry_count;
    if total_entries == 0 {
        eprintln!("번역된 엔트리가 없습니다.");
        return Ok(());
    }

    // ===== Stage 3: 한글 문자 수집 + 글리프 할당 =====
    eprintln!("[3/8] 한글 문자 수집 + 글리프 할당...");
    use wakuwaku_puyo::text::glyph::{build_single_table, collect_korean_frequencies};

    let mut korean_freq = collect_korean_frequencies(
        &scan,
        &seq_scan,
        if bin_scan.entry_count > 0 {
            Some(&bin_scan)
        } else {
            None
        },
    );
    if let Some(append_text) = seq_growth_spec.and_then(|spec| spec.append_text) {
        for ch in append_text.chars().filter(|ch| ('가'..='힣').contains(ch)) {
            *korean_freq.entry(ch).or_insert(0) += 1;
        }
    }

    let all_korean: HashSet<char> = korean_freq.keys().copied().collect();
    eprintln!("  고유 한글 문자: {}개", all_korean.len());

    let charmap_json = std::fs::read_to_string(charmap_path)
        .with_context(|| format!("charmap 파일 읽기 실패: {}", charmap_path.display()))?;
    let base_table = text::GlyphTable::from_charmap_json(&charmap_json)?;

    let max_slots = korean::RECLAIMABLE_SLOTS.len() + korean::ZONE_B_16X16_SLOTS.len();
    let overflow_capacity = max_slots - OVERFLOW_GLYPH_CACHE_SLOTS + OVERFLOW_GLYPH_COLD_CAPACITY;
    let active_capacity = if overflow_glyph_cache {
        overflow_capacity
    } else {
        max_slots
    };
    if korean_freq.len() > active_capacity {
        let mut sorted: Vec<(char, usize)> =
            korean_freq.iter().map(|(&ch, &freq)| (ch, freq)).collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let overflow: Vec<String> = sorted
            .iter()
            .skip(active_capacity)
            .map(|(ch, freq)| format!("{}({})", ch, freq))
            .collect();
        anyhow::bail!(
            "글리프 수용량 부족: 필요 {}자 / 용량 {}자. 번역 조절 또는 저장소 추가 필요. 미할당 후보: {}",
            korean_freq.len(),
            active_capacity,
            overflow.join(" ")
        );
    }

    let (mut glyph_table, mappings, overflow_glyph_cache_spec) = if overflow_glyph_cache {
        let plan = build_overflow_glyph_cache_table(&base_table, &korean_freq)?;
        eprintln!(
            "  overflow glyph cache: {} hot + {} cold / {} position slots",
            plan.mappings.len(),
            plan.spec.cold_chars.len(),
            plan.spec.cache_tile_codes.len(),
        );
        (plan.table, plan.mappings, Some(plan.spec))
    } else {
        let (table, mappings) = build_single_table(&base_table, &korean_freq);
        (table, mappings, None)
    };

    if glyph_table.encode_char(' ').is_none() {
        glyph_table.add_mapping(0x0080, ' ');
    }
    if glyph_table.encode_char('\u{00B7}').is_none() {
        glyph_table.add_mapping(korean::zone_c_tile_code(69), '\u{00B7}');
    }

    if overflow_glyph_cache {
        eprintln!(
            "  글리프 할당: {} hot (물리 슬롯 {}개, raw glyph 상한 {}, cold 저장소는 MENU와 공유)",
            mappings.len(),
            max_slots,
            active_capacity,
        );
    } else {
        eprintln!(
            "  글리프 할당: {} (물리 슬롯/활성 용량 {})",
            mappings.len(),
            active_capacity,
        );
    }

    let mut overwritten_text_tiles: HashSet<u16> =
        mappings.iter().map(|&(_, tile_code)| tile_code).collect();
    if let Some(spec) = overflow_glyph_cache_spec.as_ref() {
        overwritten_text_tiles.extend(spec.cache_tile_codes.iter().copied());
    }
    validate_text_glyph_layouts(
        &[&scan, &seq_scan, &bin_scan],
        &glyph_table,
        &overwritten_text_tiles,
    )?;
    eprintln!("  16×16 동반 글리프 레이아웃: 충돌 0건");

    if overflow_glyph_cache_stress {
        let spec = overflow_glyph_cache_spec
            .as_ref()
            .context("overflow stress에 cache spec이 없음")?;
        let diagnostic = install_overflow_glyph_stress(&mut scan, spec)?;
        eprintln!(
            "  overflow stress: OPEN_A_MES_P000에 서로 다른 cold {}자 (3×17) 주입",
            diagnostic.chars().count(),
        );
    }

    // MENU workspace/회수 arena를 모두 쓴 뒤에도 남는 초과 텍스트는 실제 cold
    // glyph 다음의 미사용 catalog 슬롯에 둔다. FONT16B를 쓰기 전에 동일 원본에서
    // 계획을 산출해 글리프 수와 텍스트 저장소가 함께 수용되는지 fail-closed한다.
    let menu_external_continuation_plan =
        if let (Some(spec), Some(menu_patches)) = (
            overflow_glyph_cache_spec.as_ref(),
            seq_scan.groups.get("MENU.SEQ"),
        ) {
            let (menu_data, _, _, _) =
                extract_and_decompress(tracked.disc(), &iso, "MENU.SEQ", *b"seq")?;
            let target = menu_external_continuation_target(spec)?;
            let (_, warnings, report, plan) =
                text::apply_seq_patches_menu_append_with_external_continuation(
                    &menu_data,
                    menu_patches,
                    &glyph_table,
                    MENU_SEQ_LOAD_ADDR,
                    MENU_SEQ_MAX_SIZE,
                    target,
                )
                .context("MENU 외부 continuation 사전 계획 실패")?;
            ensure!(
                warnings.is_empty()
                    && report.fixed_slot_ff00 == 0
                    && report.fixed_slot_ff01 == 0
                    && report.fixed_slot_ff08 == 0,
                "MENU 외부 continuation 적용 후에도 고정 슬롯 blocker가 남음: warnings {}, FF00/FF01/FF08 {}/{}/{}",
                warnings.len(),
                report.fixed_slot_ff00,
                report.fixed_slot_ff01,
                report.fixed_slot_ff08,
            );
            if plan.bytes.is_empty() {
                None
            } else {
                eprintln!(
                    "  MENU 외부 continuation 계획: {} 엔트리/{} unique, {}B at 0x{:08X}",
                    report.external_chained_entries,
                    report.external_unique_continuations,
                    report.external_continuation_bytes,
                    plan.target_address,
                );
                Some(plan)
            }
        } else {
            None
        };

    // ===== Stage 4: 폰트 패치 =====
    let font_data = std::fs::read(font_path)
        .with_context(|| format!("폰트 파일 읽기 실패: {}", font_path.display()))?;
    let font = korean::load_font(&font_data)?;

    // 스프라이트 폰트 설정 로드 (JSON)
    let sprite_fonts_raw: serde_json::Value = if sprite_fonts_path.exists() {
        let json = std::fs::read_to_string(sprite_fonts_path).with_context(|| {
            format!(
                "스프라이트 폰트 JSON 읽기 실패: {}",
                sprite_fonts_path.display()
            )
        })?;
        serde_json::from_str(&json).with_context(|| "스프라이트 폰트 JSON 파싱 실패")?
    } else {
        serde_json::Value::Object(serde_json::Map::new())
    };

    // glyph_size: CLI 인수가 기본값(16.0)이 아니면 CLI 우선, 아니면 JSON, 아니면 16.0
    let glyph_size = if glyph_size != 16.0 {
        glyph_size
    } else {
        sprite_fonts_raw
            .get("glyph_size")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32)
            .unwrap_or(16.0)
    };
    let overflow_glyph_catalog = overflow_glyph_cache_spec.as_ref().map(|spec| {
        let chars = overflow_glyph_catalog_chars(spec);
        korean::generate_tiles(&font, &chars, glyph_size)
    });

    let sprite_fonts_config: HashMap<String, Option<String>> = {
        let obj = sprite_fonts_raw.as_object().cloned().unwrap_or_default();
        obj.into_iter()
            .filter(|(k, _)| k != "glyph_size")
            .map(|(k, v)| {
                let val = match v {
                    serde_json::Value::String(s) => Some(s),
                    serde_json::Value::Null => None,
                    _ => None,
                };
                (k, val)
            })
            .collect()
    };

    let load_sprite_font = |key: &str| -> Result<fontdue::Font> {
        if let Some(Some(path_str)) = sprite_fonts_config.get(key) {
            let data = std::fs::read(path_str)
                .with_context(|| format!("{} 폰트 읽기 실패: {}", key, path_str))?;
            let f = korean::load_font(&data)?;
            eprintln!("  {} 폰트: {}", key, path_str);
            Ok(f)
        } else if let Some(Some(path_str)) = sprite_fonts_config.get("default") {
            let data = std::fs::read(path_str)
                .with_context(|| format!("default 폰트 읽기 실패: {}", path_str))?;
            Ok(korean::load_font(&data)?)
        } else {
            Ok(font.clone())
        }
    };

    let _default_sprite_font = load_sprite_font("default")?;
    let save16_font = load_sprite_font("save16")?;
    let save256_font = load_sprite_font("save256")?;

    let mut font16b_runtime_size = None;
    if all_korean.is_empty() {
        eprintln!("[4/8] 폰트 패치... (한글 없음, 건너뜀)");
    } else {
        eprintln!("[4/8] 폰트 패치...");

        // FONT16B.CEL 추출 + 압축 해제 (원본 기반)
        let font16b_entry = iso
            .find_file(tracked.disc(), "FONT16B.CEL")?
            .ok_or_else(|| anyhow::anyhow!("FONT16B.CEL을 찾을 수 없음"))?;
        let font16b_compressed = iso.extract_file(tracked.disc(), &font16b_entry)?;
        let font16b_subtype = compression::parse_header(&font16b_compressed)
            .map_err(|e| anyhow::anyhow!("FONT16B.CEL CNX 헤더 파싱 실패: {}", e))?
            .subtype;
        let mut font16b = compression::decompress(&font16b_compressed)?;
        // 슬롯 824-827의 BL/BR 타일이 원본 파일 범위 밖이므로 확장.
        // 원본: 4080타일 × 32B = 130,560B → 확장: 4088타일 × 32B = 130,816B
        const EXTENDED_CEL_SIZE: usize = 4088 * 32; // 130,816
        if font16b.len() < EXTENDED_CEL_SIZE {
            font16b.resize(EXTENDED_CEL_SIZE, 0);
        }
        let original_compressed_len = font16b_compressed.len();
        let font16b_lba = font16b_entry.lba;

        let (glyph_count, rerender_count) =
            patch_fonts(&mut font16b, &font, &charmap_json, &mappings, glyph_size)?;

        if let Some(catalog) = overflow_glyph_catalog.as_ref() {
            install_overflow_glyph_cold_catalog(&mut font16b, catalog)?;
            let spec = overflow_glyph_cache_spec
                .as_ref()
                .context("overflow cold catalog에 resolver spec이 없음")?;
            install_overflow_glyph_replica_helper(&mut font16b, spec)?;
            if let Some(plan) = menu_external_continuation_plan.as_ref() {
                let reserved_slots =
                    install_menu_external_continuation(&mut font16b, spec, plan)?;
                eprintln!(
                    "  MENU 외부 continuation: {}B / {} cold slots at 0x{:08X}",
                    plan.bytes.len(),
                    reserved_slots,
                    plan.target_address,
                );
            }
            install_overflow_glyph_wrapper(&mut font16b, spec)?;
            eprintln!(
                "  overflow cold catalog: {} glyphs, VDP2 0x{:05X}..0x{:05X}",
                catalog.len(),
                OVERFLOW_GLYPH_COLD_OFFSET,
                OVERFLOW_GLYPH_COLD_END - 1,
            );
            eprintln!(
                "  overflow resolver code: VDP2 0x{:05X}..0x{:05X}",
                OVERFLOW_GLYPH_WRAPPER_OFFSET,
                OVERFLOW_GLYPH_WRAPPER_OFFSET + OVERFLOW_GLYPH_WRAPPER_SIZE - 1,
            );
        }
        font16b_runtime_size = Some(font16b.len() as u32);

        // FONT16B.CEL 압축 + 디스크 쓰기
        let compressed = compression::compress(&font16b, &font16b_subtype);
        pipeline::write_compressed_file(
            &mut tracked,
            &iso,
            "FONT16B.CEL",
            &compressed,
            original_compressed_len,
            font16b_lba,
        )?;
        eprintln!(
            "  FONT16B.CEL: {} 한글 + {} 리렌더링 글리프",
            glyph_count, rerender_count
        );

        if runtime_font_poc {
            let sentinel_end = RUNTIME_FONT_SENTINEL_OFFSET + 32;
            if sentinel_end > font16b.len() {
                anyhow::bail!("runtime font sentinel 타일이 FONT16B.CEL 범위를 벗어남");
            }

            let mut font16r = font16b.clone();
            let mut font16s = font16b.clone();
            font16r[RUNTIME_FONT_SENTINEL_OFFSET..sentinel_end].fill(0x55);
            font16s[RUNTIME_FONT_SENTINEL_OFFSET..sentinel_end].fill(0xAA);

            let variants = [
                (
                    "FONT16R.CEL",
                    compression::compress(&font16r, &font16b_subtype),
                ),
                (
                    "FONT16S.CEL",
                    compression::compress(&font16s, &font16b_subtype),
                ),
            ];
            let total_sectors: u32 = variants
                .iter()
                .map(|(_, data)| data.len().div_ceil(2048) as u32)
                .sum();
            let base_lba = iso
                .find_free_region(tracked.disc(), total_sectors)
                .context("runtime font PoC용 연속 빈 영역 탐색 실패")?;

            let mut lba = base_lba;
            for (name, data) in variants {
                if iso.find_file(tracked.disc(), name)?.is_some() {
                    anyhow::bail!("runtime font PoC 파일이 이미 ISO에 존재함: {name}");
                }
                tracked
                    .write_file_at(lba, &data, name)
                    .with_context(|| format!("{name} 진단 파일 쓰기 실패"))?;
                iso.add_file_entry_tracked(&mut tracked, name, lba, data.len() as u32)
                    .with_context(|| format!("{name} ISO 엔트리 추가 실패"))?;
                eprintln!(
                    "  {name}: sentinel tile 0x{RUNTIME_FONT_SENTINEL_OFFSET:04X}, LBA 0x{lba:X}"
                );
                lba += data.len().div_ceil(2048) as u32;
            }
        }
    }

    // ===== Stage 5a: CSFONT.SPR 던전 이름 패치 =====
    {
        eprintln!("[5/8] CSFONT.SPR 패치...");
        let (mut csfont, csfont_subtype, csfont_orig_len, csfont_lba) =
            extract_and_decompress(tracked.disc(), &iso, "CSFONT.SPR", *b"bit")?;
        let csfont_font = load_sprite_font("csfont")?;
        super::build_sprites::patch_csfont(&mut csfont, &csfont_font)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "CSFONT.SPR",
            &csfont,
            &csfont_subtype,
            csfont_orig_len,
            csfont_lba,
        )?;
        eprintln!("  8 던전 이름 패치 완료");
    }

    // ===== Stage 5b: SAVE_16.SPR 에러 메시지 패치 =====
    {
        let (mut save16, save16_subtype, save16_orig_len, save16_lba) =
            extract_and_decompress(tracked.disc(), &iso, "SAVE_16.SPR", *b"bit")?;
        super::build_sprites::patch_save16(&mut save16, &save16_font)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "SAVE_16.SPR",
            &save16,
            &save16_subtype,
            save16_orig_len,
            save16_lba,
        )?;
        eprintln!("  SAVE_16.SPR: 에러 메시지 4건 + 확인 버튼 2건 + 저장 메시지 2건 패치 완료");
    }

    // ===== Stage 5c: SAVE_256.SPR 저장 장치 라벨 (8bpp, 144px) =====
    {
        let (mut save256, save256_subtype, save256_orig_len, save256_lba) =
            extract_and_decompress(tracked.disc(), &iso, "SAVE_256.SPR", *b"bit")?;
        super::build_sprites::patch_save256(&mut save256, &save256_font)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "SAVE_256.SPR",
            &save256,
            &save256_subtype,
            save256_orig_len,
            save256_lba,
        )?;
        eprintln!("  SAVE_256.SPR: 저장 장치 라벨 4 패치 완료");
    }

    // ===== Stage 5d: SPR 오버라이드 (assets/spr_override/) =====
    {
        let override_dir = std::path::Path::new("assets/spr_override");
        if override_dir.exists() {
            for entry in std::fs::read_dir(override_dir)? {
                let entry = entry?;
                let filename = entry.file_name().to_string_lossy().to_string();
                if !filename.ends_with(".SPR") && !filename.ends_with(".CEL") {
                    continue;
                }
                if let Some(iso_entry) = iso.find_file(tracked.disc(), &filename)? {
                    let orig = iso.extract_file(tracked.disc(), &iso_entry)?;
                    let override_data = std::fs::read(entry.path())?;
                    pipeline::write_compressed_file(
                        &mut tracked,
                        &iso,
                        &filename,
                        &override_data,
                        orig.len(),
                        iso_entry.lba,
                    )?;
                    eprintln!("  {}: 오버라이드 교체 완료", filename);
                }
            }
        }
    }

    // ===== Stage 5e: MENU1S.SPR 메뉴 라벨 패치 =====
    {
        let (mut menu1s, menu1s_subtype, menu1s_orig_len, menu1s_lba) =
            extract_and_decompress(tracked.disc(), &iso, "MENU1S.SPR", *b"bit")?;
        let menu64_font = load_sprite_font("menu1s_64")?;
        let menu56_font = load_sprite_font("menu1s_56")?;
        super::build_sprites::patch_menu1s(&mut menu1s, &menu64_font, &menu56_font)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "MENU1S.SPR",
            &menu1s,
            &menu1s_subtype,
            menu1s_orig_len,
            menu1s_lba,
        )?;
        eprintln!("  MENU1S.SPR: 캐릭터 이름 3 패치 완료");
        eprintln!("  MENU1S.SPR: 메뉴 라벨 5 패치 완료");
    }

    // ===== Stage 5f: RANK16.SPR 랭킹 화면 패치 =====
    {
        let (mut rank16, rank16_subtype, rank16_orig_len, rank16_lba) =
            extract_and_decompress(tracked.disc(), &iso, "RANK16.SPR", *b"bit")?;
        let rank96_font = load_sprite_font("rank96")?;
        let rank64_font = load_sprite_font("rank64")?;
        let rank48_font = load_sprite_font("rank48")?;
        let rank32_font = load_sprite_font("rank32")?;
        super::build_sprites::patch_rank16(
            &mut rank16,
            &rank96_font,
            &rank64_font,
            &rank48_font,
            &rank32_font,
        )?;
        write_patched_file(
            &mut tracked,
            &iso,
            "RANK16.SPR",
            &rank16,
            &rank16_subtype,
            rank16_orig_len,
            rank16_lba,
        )?;
        eprintln!("  RANK16.SPR: 이름 13건 + 순위 9건 + 타이틀 7건 + 꼴찌 패치 완료");
    }

    // ===== Stage 5g: STAGE.SPR 스테이지 선택 라벨 패치 =====
    {
        let (mut stage, stage_subtype, stage_orig_len, stage_lba) =
            extract_and_decompress(tracked.disc(), &iso, "STAGE.SPR", *b"bit")?;
        let stage_font = load_sprite_font("stage48")?;
        super::build_sprites::patch_stage(&mut stage, &stage_font)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "STAGE.SPR",
            &stage,
            &stage_subtype,
            stage_orig_len,
            stage_lba,
        )?;
        eprintln!("  STAGE.SPR: 스테이지명 7건 패치 완료");
    }

    // ===== Stage 5h: WORLDS2.SPR 월드맵 라벨 패치 =====
    {
        let (mut worlds2, worlds2_subtype, worlds2_orig_len, worlds2_lba) =
            extract_and_decompress(tracked.disc(), &iso, "WORLDS2.SPR", *b"bit")?;
        let worlds2_font = load_sprite_font("worlds2")?;
        let bg_path = sprite_fonts_path
            .parent()
            .unwrap_or(Path::new("assets"))
            .join("worlds2_bg.bin");
        super::build_sprites::patch_worlds2(&mut worlds2, &worlds2_font, &bg_path)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "WORLDS2.SPR",
            &worlds2,
            &worlds2_subtype,
            worlds2_orig_len,
            worlds2_lba,
        )?;
        eprintln!("  WORLDS2.SPR: 월드맵 라벨 9건 패치 완료");
    }

    // ===== Stage 5i: CSMES.SPR 중단 데이터 확인 UI 패치 =====
    {
        let (mut csmes, csmes_subtype, csmes_orig_len, csmes_lba) =
            extract_and_decompress(tracked.disc(), &iso, "CSMES.SPR", *b"bit")?;
        let csmes_font = load_sprite_font("csmes")?;
        super::build_sprites::patch_csmes(&mut csmes, &csmes_font)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "CSMES.SPR",
            &csmes,
            &csmes_subtype,
            csmes_orig_len,
            csmes_lba,
        )?;
        eprintln!("  CSMES.SPR: 중단 데이터 UI 패치 완료 (3섹션)");
    }

    // ===== Stage 5j: FONT16S.SPR 상태이상/전투 텍스트 패치 =====
    {
        let (mut font16s, font16s_subtype, font16s_orig_len, font16s_lba) =
            extract_and_decompress(tracked.disc(), &iso, "FONT16S.SPR", *b"bit")?;
        let font16s_font = load_sprite_font("font16s")?;
        super::build_sprites::patch_font16s(&mut font16s, &font16s_font)?;
        write_patched_file(
            &mut tracked,
            &iso,
            "FONT16S.SPR",
            &font16s,
            &font16s_subtype,
            font16s_orig_len,
            font16s_lba,
        )?;
        eprintln!("  FONT16S.SPR: 상태이상/전투 텍스트 29건 패치 완료");
    }

    let mut in_place_count = 0;
    let mut relocated_count = 0;

    // ===== Stage 6: MES 파일 패치 =====
    eprintln!("[6/8] MES 파일 패치...");
    let mut mes_count = 0;

    for (source_name, patches) in &scan.groups {
        let (mes_data, mes_subtype, mes_orig_compressed_len, mes_lba) =
            extract_and_decompress(tracked.disc(), &iso, source_name, *b"mes")?;

        let patched = text::apply_mes_patches(&mes_data, patches, &glyph_table)
            .with_context(|| format!("{} 패치 실패", source_name))?;
        let write_result = write_patched_file(
            &mut tracked,
            &iso,
            source_name,
            &patched,
            &mes_subtype,
            mes_orig_compressed_len,
            mes_lba,
        )?;
        match write_result {
            pipeline::WriteResult::InPlace => in_place_count += 1,
            pipeline::WriteResult::Relocated => relocated_count += 1,
        }

        mes_count += 1;
    }
    eprintln!(
        "  {} MES 패치 완료 (in-place: {}, 재배치: {})",
        mes_count, in_place_count, relocated_count
    );

    // ===== Stage 7: SEQ 파일 패치 (타입별 디스패치) =====
    let mut seq_count = 0;
    let mut seq_trunc_warnings: Vec<String> = Vec::new();
    let mut seq_growth_runtime_size = None;
    let mut seq_append_runtime_sizes: Vec<(String, u32, u32)> = Vec::new();
    let mut seq_choice_append_entries = 0;
    let mut seq_choice_expanded_blocks = 0;
    let mut seq_scene_append_entries = 0;
    let mut seq_scene_unique_strings = 0;
    let mut seq_scene_expanded_blocks = 0;
    let mut seq_menu_append_entries = 0;
    let mut seq_menu_unique_strings = 0;
    let mut seq_menu_direct_relocated_entries = 0;
    let mut seq_menu_direct_unique_relocations = 0;
    let mut seq_menu_direct_relocated_bytes = 0;
    let mut seq_menu_required_preserve_full_relocated_entries = 0;
    let mut seq_menu_auto_relocated_entries = 0;
    let mut seq_menu_ff01_chained_entries = 0;
    let mut seq_menu_ff01_unique_continuations = 0;
    let mut seq_menu_ff01_continuation_bytes = 0;
    let mut seq_menu_external_chained_entries = 0;
    let mut seq_menu_external_unique_continuations = 0;
    let mut seq_menu_external_continuation_bytes = 0;
    let mut seq_menu_reclaimed_source_bytes = 0;
    let mut seq_menu_unresolved_without_pointer = 0;
    let mut seq_menu_unresolved_multiple_pointers = 0;
    let mut seq_menu_unresolved_unsupported_context = 0;
    let mut seq_menu_unresolved_append_budget = 0;
    let mut seq_menu_unresolved_reclaim_safety = 0;
    let mut seq_menu_unresolved_arena_layout = 0;
    let mut seq_menu_fixed_slot_ff00 = 0;
    let mut seq_menu_fixed_slot_ff01 = 0;
    let mut seq_menu_fixed_slot_ff08 = 0;
    if !seq_scan.groups.is_empty() {
        eprintln!("[7/8] SEQ 파일 패치...");
        for (source_name, patches) in &seq_scan.groups {
            ensure!(
                source_name == "MENU.SEQ" || patches.iter().all(|patch| !patch.preserve_full),
                "{source_name}: preserve_full은 MENU.SEQ의 검증된 direct relocation 또는 FF01 continuation에서만 지원함"
            );
            if iso.find_file(tracked.disc(), source_name)?.is_none() {
                eprintln!(
                    "  경고: SEQ 파일 {} 을 디스크에서 찾을 수 없음, 건너뜀",
                    source_name
                );
                continue;
            }
            let (seq_data, seq_subtype, seq_orig_compressed_len, seq_lba) =
                extract_and_decompress(tracked.disc(), &iso, source_name, *b"seq")?;

            // SEQ 타입별 패치 디스패치
            let (patched, warnings) = if seq_growth_spec
                .is_some_and(|spec| source_name == spec.file_name)
            {
                let spec = seq_growth_spec.unwrap();
                let (patched, warnings, report, base_report) =
                    build_seq_growth_poc_on_translated_base(
                        &seq_data,
                        patches,
                        &glyph_table,
                        spec,
                    )
                    .with_context(|| format!("{} 성장 PoC 생성 실패", spec.file_name))?;
                seq_growth_runtime_size = Some((spec, seq_data.len() as u32, patched.len() as u32));
                if source_name.starts_with("SCENE") {
                    seq_scene_append_entries += base_report.appended_entries;
                    seq_scene_unique_strings += base_report.unique_appended_strings;
                    seq_scene_expanded_blocks += base_report.expanded_choice_blocks;
                } else {
                    seq_choice_append_entries += base_report.appended_entries;
                    seq_choice_expanded_blocks += base_report.expanded_choice_blocks;
                }
                eprintln!(
                    "  {} growth PoC: {} → {}B, base appendix {}건/{} unique (+{}B), base pointer {}, base box {}, growth pointer fields moved {}, values changed {}",
                    spec.file_name,
                    seq_data.len(),
                    patched.len(),
                    base_report.appended_entries,
                    base_report.unique_appended_strings,
                    base_report.appended_bytes,
                    base_report.redirected_pointer_fields,
                    base_report.expanded_choice_blocks,
                    report.pointer_fields_moved,
                    report.pointer_values_changed,
                );
                (patched, warnings)
            } else if source_name == "MENU.SEQ" {
                // MENU.SEQ: 유일한 4바이트 정렬 포인터가 증명된 초과 엔트리만
                // EOF/회수 arena로 보내고, 그래도 남는 초과 엔트리는 cold catalog의
                // 외부 continuation으로 잇는다. 외부 계획은 FONT16B 기록 전에 만든
                // 것과 byte-for-byte 같아야 한다.
                let (patched, warnings, report) =
                    if let Some(expected_plan) = menu_external_continuation_plan.as_ref() {
                        let (patched, warnings, report, actual_plan) =
                            text::apply_seq_patches_menu_append_with_external_continuation(
                                &seq_data,
                                patches,
                                &glyph_table,
                                MENU_SEQ_LOAD_ADDR,
                                MENU_SEQ_MAX_SIZE,
                                expected_plan.target_address,
                            )
                            .with_context(|| {
                                format!("{} 외부 continuation 패치 실패", source_name)
                            })?;
                        ensure!(
                            actual_plan == *expected_plan,
                            "{source_name}: FONT16B 사전 계획과 MENU 외부 continuation payload가 다름"
                        );
                        (patched, warnings, report)
                    } else {
                        text::apply_seq_patches_menu_append(
                            &seq_data,
                            patches,
                            &glyph_table,
                            MENU_SEQ_LOAD_ADDR,
                            MENU_SEQ_MAX_SIZE,
                        )
                        .with_context(|| {
                            format!("{} unique pointer appendix 패치 실패", source_name)
                        })?
                    };
                if report.appended_entries > 0 {
                    seq_append_runtime_sizes.push((
                        source_name.clone(),
                        u32::try_from(report.original_size)
                            .context("MENU 원본 크기 u32 변환 실패")?,
                        u32::try_from(report.patched_size)
                            .context("MENU 패치 크기 u32 변환 실패")?,
                    ));
                }
                seq_menu_append_entries += report.appended_entries;
                seq_menu_unique_strings += report.unique_appended_strings;
                seq_menu_direct_relocated_entries += report.direct_relocated_entries;
                seq_menu_direct_unique_relocations += report.direct_unique_relocations;
                seq_menu_direct_relocated_bytes += report.direct_relocated_bytes;
                seq_menu_required_preserve_full_relocated_entries +=
                    report.required_preserve_full_relocated_entries;
                seq_menu_auto_relocated_entries += report.auto_relocated_entries;
                seq_menu_ff01_chained_entries += report.ff01_chained_entries;
                seq_menu_ff01_unique_continuations += report.ff01_unique_continuations;
                seq_menu_ff01_continuation_bytes += report.ff01_continuation_bytes;
                seq_menu_external_chained_entries += report.external_chained_entries;
                seq_menu_external_unique_continuations += report.external_unique_continuations;
                seq_menu_external_continuation_bytes += report.external_continuation_bytes;
                seq_menu_reclaimed_source_bytes += report.reclaimed_source_bytes;
                seq_menu_unresolved_without_pointer += report.unresolved_without_pointer;
                seq_menu_unresolved_multiple_pointers += report.unresolved_multiple_pointers;
                seq_menu_unresolved_unsupported_context += report.unresolved_unsupported_context;
                seq_menu_unresolved_append_budget += report.unresolved_append_budget;
                seq_menu_unresolved_reclaim_safety += report.unresolved_reclaim_safety;
                seq_menu_unresolved_arena_layout += report.unresolved_arena_layout;
                seq_menu_fixed_slot_ff00 += report.fixed_slot_ff00;
                seq_menu_fixed_slot_ff01 += report.fixed_slot_ff01;
                seq_menu_fixed_slot_ff08 += report.fixed_slot_ff08;
                ensure!(
                    report.unresolved_unaligned_pointer == 0,
                    "MENU 유일 포인터가 4바이트 비정렬인 초과 엔트리 {}건",
                    report.unresolved_unaligned_pointer
                );
                eprintln!(
                    "  MENU unique pointer: appendix {}건/{} unique (문자열 {}B, EOF arena {}B, 총 증가 {}B, workspace 잔여 {}B), direct full relocation {}건/{} unique (필수 {}, 자동 {}, payload {}B), 내부 FF01 chain {}건/{} unique (continuation {}B / 회수 슬롯 {}B), 외부 FF01 chain {}건/{} unique (continuation {}B), 고정 슬롯 FF00/FF01/FF08 {}/{}/{}, 무참조 {}, 복수참조 {}, 미분류 문맥 {}, 미승격 {} (회수 안전성 {}, arena 배치 {})",
                    report.appended_entries,
                    report.unique_appended_strings,
                    report.appendix_string_bytes,
                    report.arena_eof_bytes,
                    report.appended_bytes,
                    report.max_patched_size - report.patched_size,
                    report.direct_relocated_entries,
                    report.direct_unique_relocations,
                    report.required_preserve_full_relocated_entries,
                    report.auto_relocated_entries,
                    report.direct_relocated_bytes,
                    report.ff01_chained_entries,
                    report.ff01_unique_continuations,
                    report.ff01_continuation_bytes,
                    report.reclaimed_source_bytes,
                    report.external_chained_entries,
                    report.external_unique_continuations,
                    report.external_continuation_bytes,
                    report.fixed_slot_ff00,
                    report.fixed_slot_ff01,
                    report.fixed_slot_ff08,
                    report.unresolved_without_pointer,
                    report.unresolved_multiple_pointers,
                    report.unresolved_unsupported_context,
                    report.unresolved_append_budget,
                    report.unresolved_reclaim_safety,
                    report.unresolved_arena_layout,
                );
                (patched, warnings)
            } else if source_name.ends_with("_GA.SEQ")
                || source_name.ends_with("_GR.SEQ")
                || source_name.ends_with("_GS.SEQ")
            {
                // GA/GR/GS: 초과 direct choice만 EOF appendix로 보내고 정확한 필드만 변경.
                // 후속 데이터와 나머지 주소형 값은 움직이지 않는다.
                let (patched, warnings, report) = text::apply_seq_patches_choice_append(
                    &seq_data,
                    patches,
                    &glyph_table,
                    0x0020_9000,
                )
                .with_context(|| format!("{} direct choice appendix 패치 실패", source_name))?;
                if report.appended_entries > 0 {
                    seq_append_runtime_sizes.push((
                        source_name.clone(),
                        u32::try_from(report.original_size)
                            .context("SEQ 원본 크기 u32 변환 실패")?,
                        u32::try_from(report.patched_size)
                            .context("SEQ 패치 크기 u32 변환 실패")?,
                    ));
                }
                seq_choice_append_entries += report.appended_entries;
                seq_choice_expanded_blocks += report.expanded_choice_blocks;
                eprintln!(
                    "  {} direct choice: appendix {}건 (+{}B), pointer {}개, box {}개 조절",
                    source_name,
                    report.appended_entries,
                    report.appended_bytes,
                    report.redirected_pointer_fields,
                    report.expanded_choice_blocks,
                );
                (patched, warnings)
            } else if source_name.starts_with("SCENE") {
                // SCENE: 초과 텍스트는 유일한 8404 0032 포인터가 증명된 경우에만
                // EOF appendix로 보내고, 나머지 코드·데이터·주소는 움직이지 않는다.
                let (patched, warnings, report) =
                    text::apply_seq_patches_explicit_text_append(
                        &seq_data,
                        patches,
                        &glyph_table,
                        0x0020_9000,
                    )
                    .with_context(|| format!("{} explicit text appendix 패치 실패", source_name))?;
                if report.appended_entries > 0 {
                    seq_append_runtime_sizes.push((
                        source_name.clone(),
                        u32::try_from(report.original_size)
                            .context("SCENE 원본 크기 u32 변환 실패")?,
                        u32::try_from(report.patched_size)
                            .context("SCENE 패치 크기 u32 변환 실패")?,
                    ));
                }
                seq_scene_append_entries += report.appended_entries;
                seq_scene_unique_strings += report.unique_appended_strings;
                seq_scene_expanded_blocks += report.expanded_choice_blocks;
                eprintln!(
                    "  {} explicit text: appendix {}건/{} unique (+{}B), pointer {}개, box {}개 조절",
                    source_name,
                    report.appended_entries,
                    report.unique_appended_strings,
                    report.appended_bytes,
                    report.redirected_pointer_fields,
                    report.expanded_choice_blocks,
                );
                (patched, warnings)
            } else if source_name == "GAME.SEQ" || source_name == "MAP.SEQ" {
                // GAME/MAP: 포인터 relocation (베이스 0x00200000).
                // 던전 진입·맵 확인 선택창도 GA/GR/GS·SCENE과 같은 폭·viewport 계약을 쓴다.
                let (patched, warnings, report) = text::apply_seq_patches_choice_block_with_geometry(
                    &seq_data,
                    patches,
                    &glyph_table,
                    0x00200000,
                )
                .with_context(|| format!("{} 포인터 relocation 패치 실패", source_name))?;
                seq_choice_expanded_blocks += report.expanded_choice_blocks;
                eprintln!(
                    "  {} relocation: 포인터 {}개 (필드 이동 {}, 값 변경 {}), box {}개 조절",
                    source_name,
                    report.relocation.pointer_candidates,
                    report.relocation.pointer_fields_moved,
                    report.relocation.pointer_values_changed,
                    report.expanded_choice_blocks,
                );
                (patched, warnings)
            } else {
                // 기타: 기존 고정 길이 교체
                text::apply_seq_patches(&seq_data, patches, &glyph_table)
                    .with_context(|| format!("{} SEQ 패치 실패", source_name))?
            };

            for w in &warnings {
                eprintln!("  경고: {}", w);
            }
            seq_trunc_warnings.extend(warnings);
            let write_result = write_patched_file(
                &mut tracked,
                &iso,
                source_name,
                &patched,
                &seq_subtype,
                seq_orig_compressed_len,
                seq_lba,
            )?;
            match write_result {
                pipeline::WriteResult::InPlace => in_place_count += 1,
                pipeline::WriteResult::Relocated => relocated_count += 1,
            }

            seq_count += 1;
        }
        eprintln!(
            "  {} SEQ 패치 완료 (고정 슬롯 release blocker: {}건)",
            seq_count,
            seq_trunc_warnings.len()
        );
    } else {
        eprintln!("[7/8] SEQ 파일 패치... (대상 없음, 건너뜀)");
    }
    ensure!(
        !seq_growth_poc || seq_growth_runtime_size.is_some(),
        "--seq-growth-poc가 활성화됐지만 {}가 패치 대상에 없음",
        seq_growth_spec.unwrap().file_name,
    );

    // ===== Stage 7b: 바이너리 타일코드 문자열 패치 =====
    // 0WAKUPUY.BIN 내 FF00-종료 타일코드 문자열을 한글로 교체.
    // 공통 글리프 테이블 사용 (루트 무관 — 바이너리는 공유).
    let mut bin_patch_count = 0;
    let bin_patches = bin_scan.groups.get("0WAKUPUY.BIN");
    if bin_patches.is_some()
        || font16b_runtime_size.is_some()
        || runtime_font_poc
        || overflow_glyph_cache
        || seq_growth_runtime_size.is_some()
        || !seq_append_runtime_sizes.is_empty()
    {
        eprintln!("[7b/8] 바이너리 문자열 패치...");
        let bin_entry = iso
            .find_file(tracked.disc(), "0WAKUPUY.BIN")?
            .context("0WAKUPUY.BIN을 찾을 수 없음")?;
        let mut bin_data = iso.extract_file(tracked.disc(), &bin_entry)?;
        let bin_lba = bin_entry.lba;

        if let Some(runtime_size) = font16b_runtime_size {
            patch_font16b_runtime_size(&mut bin_data, runtime_size)?;
            eprintln!("  FONT16B.CEL 런타임 크기: 0x{runtime_size:08X}");
        }

        if let Some(spec) = overflow_glyph_cache_spec.as_ref() {
            patch_overflow_glyph_cache_hook(&mut bin_data)?;
            eprintln!(
                "  overflow glyph resolver: 0x{:04X}..0x{:04X} → {} position slots via 0x{OVERFLOW_GLYPH_WRAPPER_ADDR:08X}",
                OVERFLOW_GLYPH_VIRTUAL_CODE,
                OVERFLOW_GLYPH_VIRTUAL_CODE + OVERFLOW_GLYPH_COLD_CAPACITY as u16 - 1,
                spec.cache_tile_codes.len(),
            );
        }

        if let Some(plan) = menu_external_continuation_plan.as_ref() {
            patch_menu_ff01_bank_wrapper(&mut bin_data, plan)?;
            eprintln!(
                "  MENU FF01 bank resolver: 0x{:08X}..0x{:08X} via 0x{MENU_FF01_BANK_WRAPPER_ADDR:08X}",
                plan.target_address,
                plan.target_address + u32::try_from(plan.bytes.len())?,
            );
        }

        if let Some((spec, original_size, new_size)) = seq_growth_runtime_size {
            ensure!(
                original_size == spec.original_size,
                "{} 원본 해제 크기 drift: expected 0x{:X}, got 0x{original_size:X}",
                spec.file_name,
                spec.original_size,
            );
            if seq_growth_poc_stale_loader_size {
                eprintln!(
                    "  {} 런타임 크기: 대조군으로 0x{original_size:08X} 유지 (실제 0x{new_size:08X})",
                    spec.file_name,
                );
            } else {
                patch_seq_runtime_size_by_name(
                    &mut bin_data,
                    spec.file_name,
                    original_size,
                    new_size,
                )?;
                eprintln!(
                    "  {} 런타임 크기: 0x{original_size:08X} → 0x{new_size:08X}",
                    spec.file_name,
                );
            }
        }

        for (file_name, original_size, new_size) in &seq_append_runtime_sizes {
            patch_seq_runtime_size_by_name(&mut bin_data, file_name, *original_size, *new_size)?;
            eprintln!(
                "  {} 런타임 크기: 0x{original_size:08X} → 0x{new_size:08X}",
                file_name,
            );
        }

        if let Some(bin_patches) = bin_patches {
            bin_patch_count = patch_binary_text_table(&mut bin_data, bin_patches, &glyph_table)?;
            eprintln!(
                "  24바이트 런타임 셀 시작점 보존: {} 엔트리",
                bin_patch_count,
            );
        }

        // 패치된 바이너리를 디스크에 쓰기 (비압축, in-place)
        let bin_sectors = bin_data.len().div_ceil(2048) as u32;
        tracked
            .write_file_at(bin_lba, &bin_data, "0WAKUPUY.BIN")
            .context("0WAKUPUY.BIN 디스크 쓰기 실패")?;
        eprintln!("  {} 엔트리 패치 → {} 섹터", bin_patch_count, bin_sectors);
    }

    // ===== Stage 8: 저장 =====
    eprintln!("[8/8] ROM 저장...");
    tracked
        .ensure_no_overlaps()
        .context("디스크 쓰기 영역 검증 실패")?;
    tracked.regenerate_edc_ecc_selective()?;
    tracked.save(output)?;

    // CUE 파일 생성
    let track2_path = rom.with_file_name(
        rom.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .replace("Track 1", "Track 2"),
    );
    let cue_path = output.with_extension("cue");
    if track2_path.exists() {
        pipeline::generate_cue(output, &track2_path, &cue_path)?;
        eprintln!("CUE: {}", cue_path.display());
    } else {
        eprintln!(
            "경고: Track 2 파일을 찾을 수 없어 CUE 파일 미생성: {}",
            track2_path.display()
        );
    }

    // 빌드 통계
    eprintln!("--- 빌드 완료 ---");
    eprintln!("  ROM: {}", output.display());
    eprintln!("  MES 패치: {}/{} 파일", mes_count, scan.groups.len());
    if seq_count > 0 {
        eprintln!("  SEQ 패치: {}/{} 파일", seq_count, seq_scan.groups.len());
        eprintln!(
            "  GA/GR/GS direct choice appendix: {} 엔트리, 선택창 {} 블록 조절",
            seq_choice_append_entries, seq_choice_expanded_blocks,
        );
        eprintln!(
            "  SCENE explicit text appendix: {} 엔트리, {} unique, 선택창 {} 블록 조절",
            seq_scene_append_entries, seq_scene_unique_strings, seq_scene_expanded_blocks,
        );
        eprintln!(
            "  MENU unique pointer appendix: {} 엔트리, {} unique, direct full relocation {}건/{} unique (필수 {}, 자동 {}, payload {}B), 내부 FF01 chain {}건/{} unique (continuation {}B / 회수 슬롯 {}B), 외부 FF01 chain {}건/{} unique (continuation {}B), 고정 슬롯 FF00/FF01/FF08 {}/{}/{}, 무참조 {}, 복수참조 {}, 미분류 문맥 {}, 미승격 {} (회수 안전성 {}, arena 배치 {})",
            seq_menu_append_entries,
            seq_menu_unique_strings,
            seq_menu_direct_relocated_entries,
            seq_menu_direct_unique_relocations,
            seq_menu_required_preserve_full_relocated_entries,
            seq_menu_auto_relocated_entries,
            seq_menu_direct_relocated_bytes,
            seq_menu_ff01_chained_entries,
            seq_menu_ff01_unique_continuations,
            seq_menu_ff01_continuation_bytes,
            seq_menu_reclaimed_source_bytes,
            seq_menu_external_chained_entries,
            seq_menu_external_unique_continuations,
            seq_menu_external_continuation_bytes,
            seq_menu_fixed_slot_ff00,
            seq_menu_fixed_slot_ff01,
            seq_menu_fixed_slot_ff08,
            seq_menu_unresolved_without_pointer,
            seq_menu_unresolved_multiple_pointers,
            seq_menu_unresolved_unsupported_context,
            seq_menu_unresolved_append_budget,
            seq_menu_unresolved_reclaim_safety,
            seq_menu_unresolved_arena_layout,
        );
    }
    eprintln!("  글리프: {} (슬롯 {}개)", mappings.len(), max_slots);
    eprintln!(
        "  쓰기: in-place {}, 재배치 {}",
        in_place_count, relocated_count
    );
    if !seq_trunc_warnings.is_empty() {
        eprintln!();
        eprintln!(
            "⚠️  SEQ 고정 슬롯 release blocker: {}건 — 전체 번역이 아직 저장되지 않음",
            seq_trunc_warnings.len()
        );
        eprintln!(
            "    저장소/참조 승격을 우선하고, 런타임 UX 파괴가 확인된 항목만 레이아웃 또는 사람 승인 문구 조정 대상으로 분류."
        );
        for w in &seq_trunc_warnings {
            eprintln!("    {}", w);
        }
        eprintln!();
    }

    Ok(())
}

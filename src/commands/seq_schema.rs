use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use wakuwaku_puyo::compression;
use wakuwaku_puyo::disc::{DiscImage, Iso9660};
use wakuwaku_puyo::text::{
    GlyphTable, PatchEntry, SeqRelocationReport, TextToken, apply_seq_patches_choice_block_audited,
};

const MAIN_BIN_NAME: &str = "0WAKUPUY.BIN";
const MAIN_BIN_RAM_BASE: u32 = 0x0600_4000;
const FILE_RECORD_TABLE_ADDR: u32 = 0x0603_CC94;
const FILE_RECORD_SIZE: usize = 28;
const FILE_RECORD_DECOMPRESSED_SIZE_OFFSET: usize = 0x0C;
const FILE_RECORD_NAME_POINTER_OFFSET: usize = 0x10;
const SEQ_LOAD_BASE: u32 = 0x0020_9000;
const CHOICE_BLOCK_MARKER: u32 = 0x8402_0032;
const CHOICE_BLOCK_SIZE: usize = 0xA0;
const CHOICE_POINTER_OFFSETS: [usize; 6] = [0x04, 0x18, 0x28, 0x6C, 0x70, 0x74];
const GROWTH_POC_FILE: &str = "FIRE_GA.SEQ";
const GROWTH_POC_ENTRY_OFFSET: usize = 0x0362;
const GROWTH_POC_ENTRY_SIZE: usize = 14;
const APPENDIX_POLICY_SCHEMA: &str = "wakuwaku-puyo-seq-appendix-policy-v2";

#[derive(Debug, Serialize)]
struct AuditReport {
    schema: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    appendix_policy_schema: Option<&'static str>,
    main_binary: &'static str,
    main_binary_ram_base: String,
    file_record_table_address: String,
    file_record_size: usize,
    seq_load_base: String,
    choice_block_size: usize,
    files: Vec<SeqFileReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    growth_poc: Option<GrowthPocReport>,
}

#[derive(Debug, Serialize)]
struct SeqFileReport {
    file: String,
    iso_compressed_size: u32,
    decompressed_size: usize,
    file_record_index: usize,
    file_record_address: String,
    record_decompressed_size: u32,
    size_matches_record: bool,
    header_entries: usize,
    choice_blocks: usize,
    choice_pointer_fields_valid: bool,
    choice_text_targets_in_region: bool,
    choice_text_targets_valid: bool,
    text_region_start: Option<usize>,
    text_region_end: Option<usize>,
    text_region_size: Option<usize>,
    in_file_pointer_candidates: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    approved_appendices: Vec<ApprovedAppendixReport>,
}

#[derive(Debug, Deserialize)]
struct AppendixPolicyFile {
    schema: String,
    files: Vec<ApprovedAppendixFileRaw>,
}

#[derive(Debug, Deserialize)]
struct ApprovedAppendixFileRaw {
    file: String,
    original_decompressed_size: String,
    terminator: String,
    fields: Vec<ApprovedAppendixFieldRaw>,
}

#[derive(Debug, Deserialize)]
struct ApprovedAppendixFieldRaw {
    pointer_field_offset: String,
    source_target_offset: String,
}

#[derive(Debug, PartialEq, Eq)]
struct ApprovedAppendixFile {
    file: String,
    original_decompressed_size: usize,
    terminator: u16,
    fields: Vec<ApprovedAppendixField>,
}

#[derive(Debug, PartialEq, Eq)]
struct ApprovedAppendixField {
    pointer_field_offset: usize,
    source_target_offset: usize,
}

#[derive(Debug, Serialize)]
struct ApprovedAppendixReport {
    pointer_field_offset: usize,
    source_target_offset: usize,
    current_target_offset: usize,
    relocated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    appendix_end: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    appendix_size: Option<usize>,
    terminator: String,
    direct_choice_text_pointer: bool,
    loader_size_exact: bool,
}

#[derive(Debug, Serialize)]
struct GrowthPocReport {
    file: &'static str,
    entry_offset: usize,
    original_entry_size: usize,
    grown_entry_size: usize,
    growth_bytes: usize,
    inserted_tile: String,
    exact_round_trip: bool,
    forward: SeqRelocationReport,
    inverse: SeqRelocationReport,
}

#[derive(Debug, PartialEq, Eq)]
struct SeqLayout {
    header_entries: usize,
    choice_blocks: usize,
    choice_pointer_fields_valid: bool,
    choice_text_targets_in_region: bool,
    text_region_start: Option<usize>,
    text_region_end: Option<usize>,
    pointer_candidates: usize,
    choice_text_pointer_fields: Vec<(usize, usize)>,
}

fn parse_hex_usize(value: &str, field: &str) -> Result<usize> {
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .context(format!("{field}는 0x 접두사의 16진수여야 함: {value}"))?;
    usize::from_str_radix(digits, 16).with_context(|| format!("{field} 16진수 파싱 실패: {value}"))
}

fn load_appendix_policy(path: Option<&Path>) -> Result<Vec<ApprovedAppendixFile>> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    let json = std::fs::read_to_string(path)
        .with_context(|| format!("appendix policy 읽기 실패: {}", path.display()))?;
    let raw: AppendixPolicyFile = serde_json::from_str(&json)
        .with_context(|| format!("appendix policy JSON 파싱 실패: {}", path.display()))?;
    ensure!(
        raw.schema == APPENDIX_POLICY_SCHEMA,
        "appendix policy schema 불일치: expected {APPENDIX_POLICY_SCHEMA}, got {}",
        raw.schema
    );

    let mut seen_files = HashSet::new();
    raw.files
        .into_iter()
        .map(|file| {
            ensure!(
                seen_files.insert(file.file.clone()),
                "appendix policy 파일 중복: {}",
                file.file
            );
            let original_decompressed_size = parse_hex_usize(
                &file.original_decompressed_size,
                "original_decompressed_size",
            )?;
            ensure!(
                original_decompressed_size.is_multiple_of(2),
                "{} original_decompressed_size가 2바이트 정렬이 아님",
                file.file
            );
            let terminator = parse_hex_usize(&file.terminator, "terminator")?;
            ensure!(
                terminator <= u16::MAX as usize,
                "terminator가 u16 범위를 벗어남"
            );
            let mut seen_fields = HashSet::new();
            let fields = file
                .fields
                .into_iter()
                .map(|field| {
                    let pointer_field_offset =
                        parse_hex_usize(&field.pointer_field_offset, "pointer_field_offset")?;
                    ensure!(
                        seen_fields.insert(pointer_field_offset),
                        "appendix policy 중복: {} field 0x{pointer_field_offset:X}",
                        file.file
                    );
                    Ok(ApprovedAppendixField {
                        pointer_field_offset,
                        source_target_offset: parse_hex_usize(
                            &field.source_target_offset,
                            "source_target_offset",
                        )?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            ensure!(
                !fields.is_empty(),
                "{} appendix policy에 승인 field가 없음",
                file.file
            );
            Ok(ApprovedAppendixFile {
                file: file.file,
                original_decompressed_size,
                terminator: terminator as u16,
                fields,
            })
        })
        .collect()
}

fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes(bytes.try_into().unwrap()))
}

fn valid_seq_pointer(value: u32, data_len: usize) -> bool {
    let end = SEQ_LOAD_BASE as u64 + data_len as u64;
    let value = value as u64;
    value >= SEQ_LOAD_BASE as u64 && value < end
}

fn pointer_target(data: &[u8], offset: usize) -> Option<usize> {
    let value = read_be_u32(data, offset)?;
    valid_seq_pointer(value, data.len()).then_some((value - SEQ_LOAD_BASE) as usize)
}

fn analyze_seq_layout(data: &[u8]) -> SeqLayout {
    let mut header_entries = 0;
    let mut header_targets = Vec::new();
    let mut offset = 0;
    while read_be_u32(data, offset) == Some(0x0300_0000) {
        let Some(target) = pointer_target(data, offset + 4) else {
            break;
        };
        header_targets.push(target);
        header_entries += 1;
        offset += 8;
    }

    let mut choice_offsets = Vec::new();
    let mut choice_text_starts = Vec::new();
    let mut choice_text_pointer_fields = Vec::new();
    let mut i = 0;
    while i + CHOICE_BLOCK_SIZE <= data.len() {
        if read_be_u32(data, i) == Some(CHOICE_BLOCK_MARKER) {
            choice_offsets.push(i);
            for field in [0x18, 0x28] {
                if let Some(target) = pointer_target(data, i + field) {
                    choice_text_pointer_fields.push((i + field, target));
                }
            }
            if let Some(target) = pointer_target(data, i + 0x74) {
                choice_text_starts.push(target);
            }
            i += CHOICE_BLOCK_SIZE;
        } else {
            i += 2;
        }
    }

    let text_region_start = choice_text_starts.into_iter().min();
    let text_region_end = text_region_start.and_then(|start| {
        header_targets
            .iter()
            .copied()
            .filter(|&target| target > start)
            .min()
    });
    let choice_pointer_fields_valid = choice_offsets.iter().all(|&choice_offset| {
        CHOICE_POINTER_OFFSETS
            .iter()
            .all(|&field| pointer_target(data, choice_offset + field).is_some())
    });
    let choice_text_targets_in_region =
        text_region_start
            .zip(text_region_end)
            .is_some_and(|(start, end)| {
                choice_text_pointer_fields.len() == choice_offsets.len() * 2
                    && choice_text_pointer_fields
                        .iter()
                        .all(|&(_, target)| target >= start && target < end)
            });

    let pointer_candidates = (0..data.len().saturating_sub(3))
        .step_by(2)
        .filter(|&offset| {
            read_be_u32(data, offset).is_some_and(|value| valid_seq_pointer(value, data.len()))
        })
        .count();

    SeqLayout {
        header_entries,
        choice_blocks: choice_offsets.len(),
        choice_pointer_fields_valid,
        choice_text_targets_in_region,
        text_region_start,
        text_region_end,
        pointer_candidates,
        choice_text_pointer_fields,
    }
}

fn validate_approved_appendices(
    file_name: &str,
    data: &[u8],
    record_size: u32,
    layout: &SeqLayout,
    policy: Option<&ApprovedAppendixFile>,
) -> Result<Vec<ApprovedAppendixReport>> {
    let Some(policy) = policy else {
        return Ok(Vec::new());
    };
    ensure!(
        policy.file == file_name,
        "{file_name} appendix policy 파일명이 호출 대상과 불일치"
    );
    ensure!(
        policy.original_decompressed_size <= data.len(),
        "{file_name} 현재 크기가 승인된 원본 크기보다 작음"
    );
    ensure!(
        data.len().is_multiple_of(2),
        "{file_name} 현재 크기가 2바이트 정렬이 아님"
    );
    let normal_region = layout
        .text_region_start
        .zip(layout.text_region_end)
        .context(format!("{file_name} 연속 텍스트 영역을 계산하지 못함"))?;
    let direct_targets: std::collections::HashMap<usize, usize> = layout
        .choice_text_pointer_fields
        .iter()
        .copied()
        .collect();
    let loader_size_exact = record_size as usize == data.len();
    ensure!(
        loader_size_exact,
        "{file_name} appendix loader record size가 실제 파일 크기와 불일치"
    );

    let mut reports = Vec::with_capacity(policy.fields.len());
    let mut relocated_targets = HashSet::new();
    for field in &policy.fields {
        ensure!(
            field.pointer_field_offset.is_multiple_of(2),
            "{file_name} appendix pointer field가 2바이트 정렬이 아님"
        );
        ensure!(
            field.source_target_offset >= normal_region.0
                && field.source_target_offset < normal_region.1,
            "{file_name} appendix source target이 기존 텍스트 영역 밖임"
        );
        let current_target_offset = *direct_targets
            .get(&field.pointer_field_offset)
            .with_context(|| {
                format!(
                    "{file_name} appendix field 0x{:X}가 실제 direct choice text pointer가 아님",
                    field.pointer_field_offset
                )
            })?;
        let relocated = current_target_offset != field.source_target_offset;
        let appendix_end = if relocated {
            ensure!(
                current_target_offset >= policy.original_decompressed_size
                    && current_target_offset < data.len(),
                "{file_name} appendix field 0x{:X}의 현재 target 0x{current_target_offset:X}이 승인된 tail 밖임",
                field.pointer_field_offset
            );
            ensure!(
                current_target_offset.is_multiple_of(2),
                "{file_name} appendix target 0x{current_target_offset:X}이 2바이트 정렬이 아님"
            );
            ensure!(
                relocated_targets.insert(current_target_offset),
                "{file_name} appendix target 0x{current_target_offset:X}이 중복됨"
            );
            Some(find_terminated_stream_end(
                data,
                current_target_offset,
                policy.terminator,
                file_name,
            )?)
        } else {
            None
        };

        reports.push(ApprovedAppendixReport {
            pointer_field_offset: field.pointer_field_offset,
            source_target_offset: field.source_target_offset,
            current_target_offset,
            relocated,
            appendix_end,
            appendix_size: appendix_end.map(|end| end - current_target_offset),
            terminator: format!("0x{:04X}", policy.terminator),
            direct_choice_text_pointer: true,
            loader_size_exact,
        });
    }

    let mut appendix_stream_starts = HashSet::new();
    let mut cursor = policy.original_decompressed_size;
    while cursor < data.len() {
        appendix_stream_starts.insert(cursor);
        cursor = find_terminated_stream_end(data, cursor, policy.terminator, file_name)?;
    }
    ensure!(
        appendix_stream_starts == relocated_targets,
        "{file_name} appendix tail stream과 승인된 relocated target 집합이 불일치: streams={appendix_stream_starts:?}, targets={relocated_targets:?}"
    );
    Ok(reports)
}

fn find_terminated_stream_end(
    data: &[u8],
    start: usize,
    terminator: u16,
    file_name: &str,
) -> Result<usize> {
    let mut cursor = start;
    while cursor + 2 <= data.len() {
        let word = u16::from_be_bytes(data[cursor..cursor + 2].try_into().unwrap());
        cursor += 2;
        if word == terminator {
            return Ok(cursor);
        }
    }
    anyhow::bail!(
        "{file_name} appendix stream 0x{start:X}이 terminator 0x{terminator:04X} 전에 파일 끝에 도달"
    )
}

fn choice_text_targets_valid(
    layout: &SeqLayout,
    data_len: usize,
    policy: Option<&ApprovedAppendixFile>,
) -> bool {
    let Some((start, end)) = layout.text_region_start.zip(layout.text_region_end) else {
        return false;
    };
    let approved_fields: std::collections::HashMap<usize, &ApprovedAppendixField> = policy
        .map(|policy| {
            policy
                .fields
                .iter()
                .map(|field| (field.pointer_field_offset, field))
                .collect()
        })
        .unwrap_or_default();
    layout
        .choice_text_pointer_fields
        .iter()
        .all(|&(field, target)| {
            if let Some(approved) = approved_fields.get(&field) {
                target == approved.source_target_offset
                    || policy.is_some_and(|policy| {
                        target >= policy.original_decompressed_size && target < data_len
                    })
            } else {
                target >= start && target < end
            }
        })
}

fn find_file_record(main_bin: &[u8], file_name: &str) -> Result<(usize, usize, u32)> {
    let mut needle = file_name.as_bytes().to_vec();
    needle.push(0);
    let name_offsets: Vec<usize> = main_bin
        .windows(needle.len())
        .enumerate()
        .filter_map(|(offset, bytes)| (bytes == needle).then_some(offset))
        .collect();
    ensure!(
        name_offsets.len() == 1,
        "{file_name} 문자열 위치가 정확히 하나가 아님: {}개",
        name_offsets.len()
    );

    let name_offset =
        u32::try_from(name_offsets[0]).context("파일명 offset이 u32 범위를 벗어남")?;
    let name_pointer = MAIN_BIN_RAM_BASE
        .checked_add(name_offset)
        .context("파일명 RAM 주소 overflow")?;
    let table_offset = (FILE_RECORD_TABLE_ADDR - MAIN_BIN_RAM_BASE) as usize;
    ensure!(
        table_offset <= main_bin.len(),
        "파일 레코드 테이블이 메인 바이너리 범위를 벗어남"
    );

    let mut matches = Vec::new();
    for (index, record) in main_bin[table_offset..]
        .chunks_exact(FILE_RECORD_SIZE)
        .enumerate()
    {
        if read_be_u32(record, FILE_RECORD_NAME_POINTER_OFFSET) == Some(name_pointer) {
            let record_offset = table_offset + index * FILE_RECORD_SIZE;
            let size = read_be_u32(record, FILE_RECORD_DECOMPRESSED_SIZE_OFFSET).unwrap();
            matches.push((index, record_offset, size));
        }
    }

    ensure!(
        matches.len() == 1,
        "{file_name}의 28바이트 파일 레코드가 정확히 하나가 아님: {}개",
        matches.len()
    );
    Ok(matches[0])
}

fn is_ga_gr_gs(name: &str) -> bool {
    name.ends_with("_GA.SEQ") || name.ends_with("_GR.SEQ") || name.ends_with("_GS.SEQ")
}

fn tokens_from_tile_stream(bytes: &[u8]) -> Result<Vec<TextToken>> {
    ensure!(bytes.len().is_multiple_of(2), "tile stream 길이가 홀수임");
    let mut tokens = Vec::with_capacity(bytes.len() / 2);
    for word in bytes.chunks_exact(2) {
        let value = u16::from_be_bytes(word.try_into().unwrap());
        if value >= 0xFF00 {
            tokens.push(TextToken::Ctrl(vec![value]));
        } else {
            tokens.push(TextToken::Tile(value));
        }
    }
    Ok(tokens)
}

fn run_growth_poc(data: &[u8], table: &GlyphTable) -> Result<GrowthPocReport> {
    let entry_end = GROWTH_POC_ENTRY_OFFSET + GROWTH_POC_ENTRY_SIZE;
    let original_entry = data
        .get(GROWTH_POC_ENTRY_OFFSET..entry_end)
        .context("FIRE_GA 성장 PoC 엔트리가 파일 범위를 벗어남")?;
    ensure!(
        original_entry.ends_with(&0xFF00u16.to_be_bytes()),
        "FIRE_GA 성장 PoC 엔트리가 FF00으로 끝나지 않음"
    );
    ensure!(
        original_entry[..original_entry.len() - 2]
            .chunks_exact(2)
            .all(|word| u16::from_be_bytes(word.try_into().unwrap()) < 0xFF00),
        "FIRE_GA 성장 PoC 엔트리 본문에 예상하지 않은 제어 코드가 있음"
    );

    let original_tokens = tokens_from_tile_stream(original_entry)?;
    let mut grown_tokens = original_tokens.clone();
    grown_tokens.insert(grown_tokens.len() - 1, TextToken::Tile(0x0080));
    let forward_patch = PatchEntry {
        offset: GROWTH_POC_ENTRY_OFFSET,
        orig_len: GROWTH_POC_ENTRY_SIZE,
        tokens: grown_tokens,
        entry_id: "FIRE_GA_R1_GROWTH".to_string(),
        replacements: None,
        no_pad: false,
        preserve_full: false,
    };
    let (grown, forward_warnings, forward) =
        apply_seq_patches_choice_block_audited(data, &[forward_patch], table, SEQ_LOAD_BASE)?;
    ensure!(forward_warnings.is_empty(), "성장 PoC forward 경고 발생");
    ensure!(
        grown.len() == data.len() + 2,
        "성장 PoC 결과가 2바이트 증가하지 않음"
    );

    let inverse_patch = PatchEntry {
        offset: GROWTH_POC_ENTRY_OFFSET,
        orig_len: GROWTH_POC_ENTRY_SIZE + 2,
        tokens: original_tokens,
        entry_id: "FIRE_GA_R1_INVERSE".to_string(),
        replacements: None,
        no_pad: false,
        preserve_full: false,
    };
    let (restored, inverse_warnings, inverse) =
        apply_seq_patches_choice_block_audited(&grown, &[inverse_patch], table, SEQ_LOAD_BASE)?;
    ensure!(inverse_warnings.is_empty(), "성장 PoC inverse 경고 발생");
    let exact_round_trip = restored == data;
    ensure!(
        exact_round_trip,
        "성장 PoC 역변환이 원본 바이트와 일치하지 않음"
    );

    Ok(GrowthPocReport {
        file: GROWTH_POC_FILE,
        entry_offset: GROWTH_POC_ENTRY_OFFSET,
        original_entry_size: GROWTH_POC_ENTRY_SIZE,
        grown_entry_size: GROWTH_POC_ENTRY_SIZE + 2,
        growth_bytes: 2,
        inserted_tile: "0x0080".to_string(),
        exact_round_trip,
        forward,
        inverse,
    })
}

pub fn cmd_audit_ga_seq_schema(
    rom_path: &Path,
    output_path: &Path,
    growth_poc: bool,
    charmap_path: &Path,
    appendix_policy_path: Option<&Path>,
) -> Result<()> {
    let appendix_policy = load_appendix_policy(appendix_policy_path)?;
    let disc = DiscImage::from_bin_file(rom_path)?;
    let iso = Iso9660::parse(&disc)?;
    let main_entry = iso
        .find_file(&disc, MAIN_BIN_NAME)?
        .context("0WAKUPUY.BIN을 찾을 수 없음")?;
    let main_bin = iso.extract_file(&disc, &main_entry)?;

    let mut entries: Vec<_> = iso
        .list_root(&disc)?
        .into_iter()
        .filter(|entry| !entry.is_directory && is_ga_gr_gs(&entry.name))
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    ensure!(
        entries.len() == 30,
        "GA/GR/GS SEQ 파일 수 불일치: {}",
        entries.len()
    );

    let mut files = Vec::with_capacity(entries.len());
    let mut growth_source = None;
    let mut approved_appendix_count = 0;
    for entry in entries {
        let compressed = iso.extract_file(&disc, &entry)?;
        ensure!(
            compression::is_cnx(&compressed),
            "{}가 CNX 파일이 아님",
            entry.name
        );
        let data = compression::decompress(&compressed)
            .with_context(|| format!("{} CNX 해제 실패", entry.name))?;
        if entry.name == GROWTH_POC_FILE {
            growth_source = Some(data.clone());
        }
        let (record_index, record_offset, record_size) = find_file_record(&main_bin, &entry.name)?;
        let layout = analyze_seq_layout(&data);
        let file_policy = appendix_policy
            .iter()
            .find(|policy| policy.file == entry.name);
        let approved_appendices = validate_approved_appendices(
            &entry.name,
            &data,
            record_size,
            &layout,
            file_policy,
        )?;
        approved_appendix_count += approved_appendices.len();
        let choice_text_targets_valid =
            choice_text_targets_valid(&layout, data.len(), file_policy);
        ensure!(
            layout.header_entries > 0,
            "{} 헤더 엔트리를 찾지 못함",
            entry.name
        );
        ensure!(
            layout.choice_blocks > 0,
            "{} choice block을 찾지 못함",
            entry.name
        );
        ensure!(
            layout.choice_pointer_fields_valid,
            "{} choice block 포인터 필드가 스키마와 불일치",
            entry.name
        );
        ensure!(
            choice_text_targets_valid,
            "{} choice text target이 계산된 텍스트 영역 또는 승인된 appendix를 벗어남",
            entry.name
        );
        let text_region_size = layout
            .text_region_start
            .zip(layout.text_region_end)
            .map(|(start, end)| end - start);

        files.push(SeqFileReport {
            file: entry.name,
            iso_compressed_size: entry.size,
            decompressed_size: data.len(),
            file_record_index: record_index,
            file_record_address: format!("0x{:08X}", MAIN_BIN_RAM_BASE + record_offset as u32),
            record_decompressed_size: record_size,
            size_matches_record: record_size as usize == data.len(),
            header_entries: layout.header_entries,
            choice_blocks: layout.choice_blocks,
            choice_pointer_fields_valid: layout.choice_pointer_fields_valid,
            choice_text_targets_in_region: layout.choice_text_targets_in_region,
            choice_text_targets_valid,
            text_region_start: layout.text_region_start,
            text_region_end: layout.text_region_end,
            text_region_size,
            in_file_pointer_candidates: layout.pointer_candidates,
            approved_appendices,
        });
    }

    ensure!(
        approved_appendix_count
            == appendix_policy
                .iter()
                .map(|policy| policy.fields.len())
                .sum::<usize>(),
        "appendix policy에 GA/GR/GS 감사 대상과 일치하지 않는 항목이 있음"
    );

    ensure!(
        files.iter().all(|file| file.size_matches_record),
        "원본 SEQ 해제 크기와 메인 바이너리 파일 레코드가 불일치"
    );

    let growth_poc = if growth_poc {
        let charmap_json = std::fs::read_to_string(charmap_path)
            .with_context(|| format!("charmap 읽기 실패: {}", charmap_path.display()))?;
        let table = GlyphTable::from_charmap_json(&charmap_json)?;
        Some(run_growth_poc(
            growth_source
                .as_deref()
                .context("FIRE_GA.SEQ 해제본 누락")?,
            &table,
        )?)
    } else {
        None
    };

    let report = AuditReport {
        schema: "wakuwaku-puyo-ga-gr-gs-seq-v2",
        appendix_policy_schema: appendix_policy_path.map(|_| APPENDIX_POLICY_SCHEMA),
        main_binary: MAIN_BIN_NAME,
        main_binary_ram_base: format!("0x{MAIN_BIN_RAM_BASE:08X}"),
        file_record_table_address: format!("0x{FILE_RECORD_TABLE_ADDR:08X}"),
        file_record_size: FILE_RECORD_SIZE,
        seq_load_base: format!("0x{SEQ_LOAD_BASE:08X}"),
        choice_block_size: CHOICE_BLOCK_SIZE,
        files,
        growth_poc,
    };

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_path, serde_json::to_string_pretty(&report)?)?;
    println!(
        "Audited {} GA/GR/GS SEQ files → {}",
        report.files.len(),
        output_path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_u32(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }

    #[test]
    fn analyzes_choice_text_region_and_pointer_candidates() {
        let mut data = vec![0u8; 0x500];
        write_u32(&mut data, 0x00, 0x0300_0000);
        write_u32(&mut data, 0x04, SEQ_LOAD_BASE + 0x3E0);
        write_u32(&mut data, 0x40, CHOICE_BLOCK_MARKER);
        write_u32(&mut data, 0x44, SEQ_LOAD_BASE + 0x98);
        write_u32(&mut data, 0x58, SEQ_LOAD_BASE + 0x362);
        write_u32(&mut data, 0x68, SEQ_LOAD_BASE + 0x370);
        write_u32(&mut data, 0xAC, SEQ_LOAD_BASE + 0xB8);
        write_u32(&mut data, 0xB0, SEQ_LOAD_BASE + 0xCA);
        write_u32(&mut data, 0xB4, SEQ_LOAD_BASE + 0x360);

        let layout = analyze_seq_layout(&data);

        assert_eq!(layout.header_entries, 1);
        assert_eq!(layout.choice_blocks, 1);
        assert!(layout.choice_pointer_fields_valid);
        assert!(layout.choice_text_targets_in_region);
        assert_eq!(layout.text_region_start, Some(0x360));
        assert_eq!(layout.text_region_end, Some(0x3E0));
        assert_eq!(layout.pointer_candidates, 7);
    }

    #[test]
    fn identifies_ga_gr_gs_names_only() {
        assert!(is_ga_gr_gs("FIRE_GA.SEQ"));
        assert!(is_ga_gr_gs("TOWER_GR.SEQ"));
        assert!(is_ga_gr_gs("BTL_GS.SEQ"));
        assert!(!is_ga_gr_gs("SCENE1A.SEQ"));
        assert!(!is_ga_gr_gs("FIRE_BG.SEQ"));
    }

    #[test]
    fn resolves_unique_file_record_by_name_pointer() {
        let table_offset = (FILE_RECORD_TABLE_ADDR - MAIN_BIN_RAM_BASE) as usize;
        let mut data = vec![0u8; table_offset + FILE_RECORD_SIZE * 3];
        let name_offset = 0x100;
        data[name_offset..name_offset + 12].copy_from_slice(b"FIRE_GA.SEQ\0");
        let record_index = 2;
        let record_offset = table_offset + record_index * FILE_RECORD_SIZE;
        write_u32(&mut data, record_offset + 0x0C, 0x1F30);
        write_u32(
            &mut data,
            record_offset + 0x10,
            MAIN_BIN_RAM_BASE + name_offset as u32,
        );

        assert_eq!(
            find_file_record(&data, "FIRE_GA.SEQ").unwrap(),
            (record_index, record_offset, 0x1F30)
        );
    }

    #[test]
    fn converts_tile_stream_controls_without_losing_words() {
        let tokens = tokens_from_tile_stream(&[0x00, 0x80, 0x05, 0x2A, 0xFF, 0x00]).unwrap();
        assert_eq!(
            tokens,
            vec![
                TextToken::Tile(0x0080),
                TextToken::Tile(0x052A),
                TextToken::Ctrl(vec![0xFF00]),
            ]
        );
    }

    fn appendix_fixture() -> (Vec<u8>, ApprovedAppendixFile) {
        let mut data = vec![0u8; 0x506];
        write_u32(&mut data, 0x00, 0x0300_0000);
        write_u32(&mut data, 0x04, SEQ_LOAD_BASE + 0x3E0);
        write_u32(&mut data, 0x40, CHOICE_BLOCK_MARKER);
        write_u32(&mut data, 0x44, SEQ_LOAD_BASE + 0x98);
        write_u32(&mut data, 0x58, SEQ_LOAD_BASE + 0x500);
        write_u32(&mut data, 0x68, SEQ_LOAD_BASE + 0x370);
        write_u32(&mut data, 0xAC, SEQ_LOAD_BASE + 0xB8);
        write_u32(&mut data, 0xB0, SEQ_LOAD_BASE + 0xCA);
        write_u32(&mut data, 0xB4, SEQ_LOAD_BASE + 0x360);
        data[0x500..0x506].copy_from_slice(&[0x00, 0x80, 0x00, 0x80, 0xFF, 0x00]);
        (
            data,
            ApprovedAppendixFile {
                file: "WAKU_GA.SEQ".to_string(),
                original_decompressed_size: 0x500,
                terminator: 0xFF00,
                fields: vec![ApprovedAppendixField {
                    pointer_field_offset: 0x58,
                    source_target_offset: 0x362,
                }],
            },
        )
    }

    #[test]
    fn accepts_only_declared_direct_choice_text_appendix() {
        let (data, policy) = appendix_fixture();
        let layout = analyze_seq_layout(&data);

        assert!(!layout.choice_text_targets_in_region);
        assert!(!choice_text_targets_valid(&layout, data.len(), None));
        let reports = validate_approved_appendices(
            "WAKU_GA.SEQ",
            &data,
            data.len() as u32,
            &layout,
            Some(&policy),
        )
        .unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].relocated);
        assert!(choice_text_targets_valid(
            &layout,
            data.len(),
            Some(&policy)
        ));
    }

    #[test]
    fn rejects_appendix_policy_for_non_text_pointer_field() {
        let (data, mut policy) = appendix_fixture();
        let layout = analyze_seq_layout(&data);
        policy.fields[0].pointer_field_offset = 0x44;

        let error = validate_approved_appendices(
            "WAKU_GA.SEQ",
            &data,
            data.len() as u32,
            &layout,
            Some(&policy),
        )
        .unwrap_err();
        assert!(error.to_string().contains("direct choice text pointer"));
    }

    #[test]
    fn rejects_appendix_when_loader_size_is_stale() {
        let (data, policy) = appendix_fixture();
        let layout = analyze_seq_layout(&data);

        let error = validate_approved_appendices(
            "WAKU_GA.SEQ",
            &data,
            policy.original_decompressed_size as u32,
            &layout,
            Some(&policy),
        )
        .unwrap_err();

        assert!(error.to_string().contains("loader record size"));
    }

    #[test]
    fn rejects_orphan_tail_stream_without_declared_target() {
        let (mut data, policy) = appendix_fixture();
        data.extend_from_slice(&[0x00, 0x80, 0xFF, 0x00]);
        let layout = analyze_seq_layout(&data);

        let error = validate_approved_appendices(
            "WAKU_GA.SEQ",
            &data,
            data.len() as u32,
            &layout,
            Some(&policy),
        )
        .unwrap_err();

        assert!(error.to_string().contains("tail stream"));
    }

    #[test]
    fn accepts_declared_field_when_retranslation_fits_original_target() {
        let (mut data, policy) = appendix_fixture();
        data.truncate(policy.original_decompressed_size);
        write_u32(
            &mut data,
            policy.fields[0].pointer_field_offset,
            SEQ_LOAD_BASE + policy.fields[0].source_target_offset as u32,
        );
        let layout = analyze_seq_layout(&data);

        let reports = validate_approved_appendices(
            "WAKU_GA.SEQ",
            &data,
            data.len() as u32,
            &layout,
            Some(&policy),
        )
        .unwrap();

        assert_eq!(reports.len(), 1);
        assert!(!reports[0].relocated);
        assert!(choice_text_targets_valid(
            &layout,
            data.len(),
            Some(&policy)
        ));
    }

    #[test]
    fn accepts_later_appendix_target_shift_without_policy_offset_change() {
        let (mut data, mut policy) = appendix_fixture();
        data[0x500..0x506].copy_from_slice(&[0x00, 0x80, 0xFF, 0x00, 0xFF, 0x00]);
        write_u32(&mut data, 0x68, SEQ_LOAD_BASE + 0x504);
        policy.fields.push(ApprovedAppendixField {
            pointer_field_offset: 0x68,
            source_target_offset: 0x370,
        });

        let first_layout = analyze_seq_layout(&data);
        validate_approved_appendices(
            "WAKU_GA.SEQ",
            &data,
            data.len() as u32,
            &first_layout,
            Some(&policy),
        )
        .unwrap();

        data.splice(0x500..0x504, [0x00, 0x80, 0x00, 0x80, 0xFF, 0x00]);
        write_u32(&mut data, 0x68, SEQ_LOAD_BASE + 0x506);
        let shifted_layout = analyze_seq_layout(&data);
        let reports = validate_approved_appendices(
            "WAKU_GA.SEQ",
            &data,
            data.len() as u32,
            &shifted_layout,
            Some(&policy),
        )
        .unwrap();

        assert_eq!(reports[1].source_target_offset, 0x370);
        assert_eq!(reports[1].current_target_offset, 0x506);
        assert!(reports[1].relocated);
    }
}

//! 번역 JSON 스캐너.
//!
//! assets/translations/scripts/ 하위 디렉토리를 스캔하여
//! 번역된 엔트리를 소스 MES 파일별로 그룹화.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::text::encoder::{parse_ko_tokens, PatchEntry};
use crate::text::script::{ScriptDump, TranslationStatus};

/// 스캔 결과: 소스 MES별 패치 엔트리 목록
pub struct ScanResult {
    /// source_name → Vec<PatchEntry>
    pub groups: HashMap<String, Vec<PatchEntry>>,
    /// 스캔한 JSON 파일 수
    pub file_count: usize,
    /// 번역된 엔트리 총 수
    pub entry_count: usize,
}

/// 번역 디렉토리 스캔. needs_review, needs_human_review, complete 폴더를 탐색.
pub fn scan_translations(base_dir: &Path) -> Result<ScanResult> {
    let scan_dirs = ["needs_review", "needs_human_review", "complete"];

    let mut groups: HashMap<String, Vec<PatchEntry>> = HashMap::new();
    let mut file_count = 0;
    let mut entry_count = 0;

    for dir_name in &scan_dirs {
        let dir_path = base_dir.join(dir_name);
        if !dir_path.is_dir() {
            continue;
        }

        let mut json_files: Vec<PathBuf> = std::fs::read_dir(&dir_path)
            .with_context(|| format!("{} 디렉토리 읽기 실패", dir_path.display()))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        json_files.sort();

        for json_path in json_files {
            let content = std::fs::read_to_string(&json_path)
                .with_context(|| format!("{} 읽기 실패", json_path.display()))?;
            let dump: ScriptDump = serde_json::from_str(&content)
                .with_context(|| format!("{} JSON 파싱 실패", json_path.display()))?;

            file_count += 1;

            let source = dump.source.clone();
            let entries = groups.entry(source).or_default();

            for entry in &dump.entries {
                // 번역된 엔트리만 포함
                if !matches!(
                    entry.status,
                    TranslationStatus::NeedsReview
                        | TranslationStatus::NeedsHumanReview
                        | TranslationStatus::Done
                ) {
                    continue;
                }

                let ko_text = match &entry.ko {
                    Some(ko) if !ko.is_empty() => ko,
                    _ => continue,
                };

                // 오프셋 파싱
                let offset = usize::from_str_radix(
                    entry.offset.trim_start_matches("0x"),
                    16,
                )
                .with_context(|| {
                    format!("엔트리 {} 오프셋 파싱 실패: {}", entry.id, entry.offset)
                })?;

                // raw_hex에서 원본 길이 계산
                let orig_len = entry
                    .raw_hex
                    .split_whitespace()
                    .count();

                // ko 텍스트 토큰 파싱
                let tokens = parse_ko_tokens(ko_text).with_context(|| {
                    format!("엔트리 {} ko 텍스트 파싱 실패", entry.id)
                })?;

                let replacements = if entry.replacements.is_empty() {
                    None
                } else {
                    Some(entry.replacements.iter()
                        .map(|pair| (pair[0].clone(), pair[1].clone()))
                        .collect())
                };

                entries.push(PatchEntry {
                    offset,
                    orig_len,
                    tokens,
                    entry_id: entry.id.clone(),
                    replacements,
                    no_pad: entry.no_pad,
                    preserve_full: entry.preserve_full,
                });

                entry_count += 1;
            }
        }
    }

    Ok(ScanResult {
        groups,
        file_count,
        entry_count,
    })
}

/// MES 파일명 목록을 콤마 구분 glob 패턴으로 필터링
pub fn filter_mes_names(names: &[impl AsRef<str>], filter: &str) -> Vec<String> {
    let patterns: Vec<&str> = filter.split(',').map(|s| s.trim()).collect();
    let mut result = Vec::new();
    for name in names {
        let name_lower = name.as_ref().to_ascii_lowercase();
        for pattern in &patterns {
            let pat_lower = pattern.to_ascii_lowercase();
            if glob_match::glob_match(&pat_lower, &name_lower) {
                result.push(name.as_ref().to_string());
                break;
            }
        }
    }
    result
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;

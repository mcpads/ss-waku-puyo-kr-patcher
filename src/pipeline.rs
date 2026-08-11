//! Pipeline orchestration for the ROM patching workflow.
//!
//! This module will coordinate the full build pipeline:
//! load disc → extract files → decompress → patch text → generate fonts →
//! compress → write back → regenerate EDC/ECC → save.

use std::path::Path;

use anyhow::{Context, Result};

use crate::compression;
use crate::disc::{DiscImage, Iso9660, SaturnHeader, TrackedDisc};

/// Load a disc image and parse its ISO 9660 filesystem.
pub fn load_disc(rom_path: &Path) -> Result<(DiscImage, Iso9660, SaturnHeader)> {
    let disc = DiscImage::from_bin_file(rom_path)?;
    let iso = Iso9660::parse(&disc)?;
    let sector0 = disc.read_user_data(0)?;
    let header = SaturnHeader::parse(sector0)?;
    Ok((disc, iso, header))
}

/// Extract and optionally decompress a file from the disc.
pub fn extract_file(disc: &DiscImage, iso: &Iso9660, name: &str) -> Result<Vec<u8>> {
    let entry = iso
        .find_file(disc, name)?
        .ok_or_else(|| anyhow::anyhow!("File not found: {}", name))?;
    let data = iso.extract_file(disc, &entry)?;

    if compression::is_cnx(&data) {
        Ok(compression::decompress(&data)?)
    } else {
        Ok(data)
    }
}

/// 압축 파일 디스크 쓰기 결과
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteResult {
    InPlace,
    Relocated,
}

/// 압축된 파일을 디스크에 쓰기. 원본 위치에 맞으면 in-place, 아니면 재배치.
pub fn write_compressed_file(
    tracked: &mut TrackedDisc,
    iso: &Iso9660,
    filename: &str,
    compressed: &[u8],
    original_compressed_len: usize,
    original_lba: u32,
) -> Result<WriteResult> {
    let sector_data_size = 2048;
    let new_sectors = compressed.len().div_ceil(sector_data_size);
    let orig_sectors = original_compressed_len.div_ceil(sector_data_size);

    if new_sectors <= orig_sectors {
        // In-place 쓰기 (패딩 추가)
        let mut padded = compressed.to_vec();
        padded.resize(orig_sectors * sector_data_size, 0);
        tracked.write_file_at(original_lba, &padded, filename)?;

        if compressed.len() != original_compressed_len {
            // ISO 파일 크기 업데이트
            iso.patch_file_size_tracked(tracked, filename, compressed.len() as u32)?;
        }
        Ok(WriteResult::InPlace)
    } else {
        // 재배치 필요
        iso.relocate_file_tracked(tracked, filename, compressed)?;
        Ok(WriteResult::Relocated)
    }
}

/// CUE 파일 내용 생성 (테스트 가능한 순수 함수)
pub fn generate_cue_content(bin_filename: &str, track2_filename: &str) -> String {
    format!(
        "FILE \"{}\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\nFILE \"{}\" BINARY\n  TRACK 02 AUDIO\n    INDEX 00 00:00:00\n    INDEX 01 00:02:01\n",
        bin_filename,
        track2_filename,
    )
}

/// CUE 파일 생성 + Track 2 복사.
///
/// Track 2를 출력 디렉토리에 복사하고, CUE에서 상대 경로로 참조.
pub fn generate_cue(bin_path: &Path, track2_path: &Path, cue_path: &Path) -> Result<()> {
    let bin_filename = bin_path.file_name()
        .ok_or_else(|| anyhow::anyhow!("BIN 파일명 추출 실패"))?
        .to_string_lossy();

    let output_dir = bin_path.parent().unwrap_or(Path::new("."));

    // Track 2를 출력 디렉토리에 BIN과 같은 이름 패턴으로 복사
    let bin_stem = bin_path.file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let track2_dest_name = format!("{}_Track2.bin", bin_stem);
    let track2_dest = output_dir.join(&track2_dest_name);
    std::fs::copy(track2_path, &track2_dest)
        .with_context(|| format!("Track 2 복사 실패: {} → {}", track2_path.display(), track2_dest.display()))?;

    let content = generate_cue_content(&bin_filename, &track2_dest_name);
    std::fs::write(cue_path, content)
        .with_context(|| format!("CUE 파일 쓰기 실패: {}", cue_path.display()))?;
    Ok(())
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;

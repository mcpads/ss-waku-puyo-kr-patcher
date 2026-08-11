//! [`TrackedDisc`]: a write-tracking wrapper around [`DiscImage`].
//!
//! Every write operation requires a human-readable label that records *who*
//! wrote *which* sectors.

use std::path::Path;

use super::sector::{DiscError, DiscImage, Sector, USER_DATA_SIZE};
use super::tracked_regions::SectorRegionTracker;

pub struct TrackedDisc {
    disc: DiscImage,
    tracker: SectorRegionTracker,
}

impl TrackedDisc {
    pub fn new(disc: DiscImage) -> Self {
        Self {
            disc,
            tracker: SectorRegionTracker::new(),
        }
    }

    pub fn disc(&self) -> &DiscImage {
        &self.disc
    }

    pub fn sector_count(&self) -> usize {
        self.disc.sector_count()
    }

    pub fn read_sector(&self, index: usize) -> Result<Sector<'_>, DiscError> {
        self.disc.read_sector(index)
    }

    pub fn read_user_data(&self, lba: usize) -> Result<&[u8], DiscError> {
        self.disc.read_user_data(lba)
    }

    pub fn extract_file(&self, lba: u32, size: u32) -> Result<Vec<u8>, DiscError> {
        self.disc.extract_file(lba, size)
    }

    pub fn write_user_data_at(
        &mut self,
        lba: usize,
        data: &[u8],
        label: &str,
    ) -> Result<(), DiscError> {
        self.tracker.register(lba, 1, label);
        #[allow(deprecated)]
        self.disc.write_user_data_at(lba, data)
    }

    pub fn write_file_at(
        &mut self,
        lba: u32,
        data: &[u8],
        label: &str,
    ) -> Result<usize, DiscError> {
        let sectors_needed = data.len().div_ceil(USER_DATA_SIZE);
        self.tracker
            .register(lba as usize, sectors_needed, label);
        #[allow(deprecated)]
        self.disc.write_file_at(lba, data)
    }

    /// 파일 내부의 특정 오프셋에 바이트를 쓰기.
    /// file_lba = 파일 시작 LBA, file_offset = 파일 내 바이트 오프셋.
    pub fn write_bytes_at_file_offset(
        &mut self,
        file_lba: u32,
        file_offset: usize,
        data: &[u8],
        label: &str,
    ) -> Result<(), DiscError> {
        let mut remaining = data;
        let mut off = file_offset;
        while !remaining.is_empty() {
            let sector_idx = off / USER_DATA_SIZE;
            let byte_in_sector = off % USER_DATA_SIZE;
            let sector_lba = file_lba as usize + sector_idx;
            let chunk_len = remaining.len().min(USER_DATA_SIZE - byte_in_sector);

            let mut sector = self.disc.read_user_data(sector_lba)?.to_vec();
            sector[byte_in_sector..byte_in_sector + chunk_len]
                .copy_from_slice(&remaining[..chunk_len]);
            self.write_user_data_at(sector_lba, &sector, label)?;

            remaining = &remaining[chunk_len..];
            off += chunk_len;
        }
        Ok(())
    }

    pub fn check(&self) -> Result<(), String> {
        self.tracker.check()
    }

    pub fn ensure_no_overlaps(&self) -> anyhow::Result<()> {
        self.check().map_err(anyhow::Error::msg)
    }

    pub fn dump_regions(&self) {
        self.tracker.dump();
    }

    pub fn region_count(&self) -> usize {
        self.tracker.len()
    }

    pub fn save(&self, path: &Path) -> Result<(), DiscError> {
        self.disc.save(path)
    }

    pub fn regenerate_edc_ecc(&mut self, data_sector_count: usize) -> anyhow::Result<usize> {
        self.disc.regenerate_edc_ecc(data_sector_count)
    }

    /// 쓰기 기록된 섹터 LBA 집합 반환.
    pub fn written_sectors(&self) -> std::collections::BTreeSet<usize> {
        let mut lbas = std::collections::BTreeSet::new();
        for region in self.tracker.regions() {
            for lba in region.start_lba..region.start_lba + region.sector_count {
                lbas.insert(lba);
            }
        }
        lbas
    }

    /// 변경된 섹터만 EDC/ECC 재생성.
    pub fn regenerate_edc_ecc_selective(&mut self) -> anyhow::Result<usize> {
        self.ensure_no_overlaps()?;
        let lbas: Vec<usize> = self.written_sectors().into_iter().collect();
        self.disc.regenerate_edc_ecc_sectors(&lbas)
    }

    pub fn into_inner(self) -> DiscImage {
        self.disc
    }
}

#[cfg(test)]
#[path = "tracked_tests.rs"]
mod tests;

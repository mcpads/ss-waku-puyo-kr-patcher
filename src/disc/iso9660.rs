//! ISO 9660 filesystem parser for CD-ROM disc images.
//!
//! Parses the Primary Volume Descriptor (PVD) at sector 16 and provides
//! directory listing and file lookup over the disc image.

use super::sector::{DiscError, DiscImage, USER_DATA_SIZE};
use super::tracked::TrackedDisc;

const PVD_SECTOR: usize = 16;
const ISO_SIGNATURE: &[u8; 5] = b"CD001";
const PVD_ROOT_DIR_RECORD_OFFSET: usize = 0x9C;

fn read_both_u32(data: &[u8]) -> u32 {
    u32::from_le_bytes([data[0], data[1], data[2], data[3]])
}

fn read_both_u16(data: &[u8]) -> u16 {
    u16::from_le_bytes([data[0], data[1]])
}

#[derive(Debug, Clone)]
pub struct PrimaryVolumeDescriptor {
    pub system_id: String,
    pub volume_id: String,
    pub volume_space_size: u32,
    pub logical_block_size: u16,
    pub root_directory_lba: u32,
    pub root_directory_size: u32,
}

#[derive(Debug, Clone)]
pub struct DirectoryEntry {
    pub name: String,
    pub lba: u32,
    pub size: u32,
    pub is_directory: bool,
}

#[derive(Debug, Clone)]
pub struct Iso9660 {
    pub pvd: PrimaryVolumeDescriptor,
}

impl Iso9660 {
    pub fn parse(disc: &DiscImage) -> Result<Self, DiscError> {
        let pvd_data = disc.read_user_data(PVD_SECTOR)?;

        if pvd_data.len() < 256 {
            return Err(DiscError::IsoParse(
                "PVD sector user data too short".into(),
            ));
        }

        if pvd_data[0] != 0x01 || &pvd_data[1..6] != ISO_SIGNATURE {
            return Err(DiscError::InvalidIsoSignature);
        }

        let read_str = |offset: usize, len: usize| -> String {
            String::from_utf8_lossy(&pvd_data[offset..offset + len])
                .trim()
                .to_string()
        };

        let system_id = read_str(0x08, 32);
        let volume_id = read_str(0x28, 32);
        let volume_space_size = read_both_u32(&pvd_data[0x50..]);
        let logical_block_size = read_both_u16(&pvd_data[0x80..]);

        let root_rec = &pvd_data[PVD_ROOT_DIR_RECORD_OFFSET..PVD_ROOT_DIR_RECORD_OFFSET + 34];
        let root_directory_lba = read_both_u32(&root_rec[2..]);
        let root_directory_size = read_both_u32(&root_rec[10..]);

        Ok(Iso9660 {
            pvd: PrimaryVolumeDescriptor {
                system_id,
                volume_id,
                volume_space_size,
                logical_block_size,
                root_directory_lba,
                root_directory_size,
            },
        })
    }

    pub fn list_root(&self, disc: &DiscImage) -> Result<Vec<DirectoryEntry>, DiscError> {
        self.list_directory(disc, self.pvd.root_directory_lba, self.pvd.root_directory_size)
    }

    pub fn list_directory(
        &self,
        disc: &DiscImage,
        dir_lba: u32,
        dir_size: u32,
    ) -> Result<Vec<DirectoryEntry>, DiscError> {
        let dir_data = disc.extract_file(dir_lba, dir_size)?;
        let mut entries = Vec::new();
        let mut offset = 0usize;

        while offset < dir_size as usize {
            let record_len = dir_data[offset] as usize;
            if record_len == 0 {
                let next_sector = (offset / USER_DATA_SIZE + 1) * USER_DATA_SIZE;
                if next_sector >= dir_size as usize {
                    break;
                }
                offset = next_sector;
                continue;
            }

            if offset + record_len > dir_data.len() {
                break;
            }

            let record = &dir_data[offset..offset + record_len];

            let lba = read_both_u32(&record[2..]);
            let size = read_both_u32(&record[10..]);
            let flags = record[25];
            let name_len = record[32] as usize;

            let name = if name_len == 0 {
                String::new()
            } else {
                let name_bytes = &record[33..33 + name_len];
                if name_len == 1 && name_bytes[0] == 0x00 {
                    ".".to_string()
                } else if name_len == 1 && name_bytes[0] == 0x01 {
                    "..".to_string()
                } else {
                    let raw = String::from_utf8_lossy(name_bytes).to_string();
                    raw.split(';').next().unwrap_or(&raw).to_string()
                }
            };

            let is_directory = flags & 0x02 != 0;

            entries.push(DirectoryEntry {
                name,
                lba,
                size,
                is_directory,
            });

            offset += record_len;
        }

        Ok(entries)
    }

    pub fn find_file(
        &self,
        disc: &DiscImage,
        path: &str,
    ) -> Result<Option<DirectoryEntry>, DiscError> {
        let components: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if components.is_empty() {
            return Ok(None);
        }

        let mut current_lba = self.pvd.root_directory_lba;
        let mut current_size = self.pvd.root_directory_size;

        for (i, component) in components.iter().enumerate() {
            let entries = self.list_directory(disc, current_lba, current_size)?;
            let target = component.to_uppercase();

            let found = entries.into_iter().find(|e| {
                let entry_name = e.name.to_uppercase();
                entry_name == target || entry_name.trim_end_matches('.') == target
            });

            match found {
                Some(entry) => {
                    if i == components.len() - 1 {
                        return Ok(Some(entry));
                    }
                    if !entry.is_directory {
                        return Ok(None);
                    }
                    current_lba = entry.lba;
                    current_size = entry.size;
                }
                None => return Ok(None),
            }
        }

        Ok(None)
    }

    pub fn extract_file(
        &self,
        disc: &DiscImage,
        entry: &DirectoryEntry,
    ) -> Result<Vec<u8>, DiscError> {
        disc.extract_file(entry.lba, entry.size)
    }

    pub fn find_free_region(
        &self,
        disc: &DiscImage,
        sectors_needed: u32,
    ) -> Result<u32, DiscError> {
        let entries = self.list_root(disc)?;

        let mut file_spans: Vec<(u32, u32)> = entries
            .iter()
            .filter(|e| !e.is_directory && e.name != "." && e.name != "..")
            .map(|e| {
                let sectors =
                    e.size.div_ceil(USER_DATA_SIZE as u32);
                (e.lba, e.lba + sectors)
            })
            .collect();
        file_spans.sort_by_key(|&(lba, _)| lba);

        let mut audio_boundary = self.pvd.volume_space_size;
        for pair in file_spans.windows(2) {
            let prev_end = pair[0].1;
            let next_start = pair[1].0;
            if next_start > prev_end + 1000 {
                audio_boundary = next_start;
                break;
            }
        }

        let last_used = file_spans
            .iter()
            .filter(|&&(_, end)| end <= audio_boundary)
            .map(|&(_, end)| end)
            .max()
            .unwrap_or(0);

        let free_start = last_used;
        if free_start + sectors_needed > audio_boundary {
            return Err(DiscError::IsoParse(format!(
                "Not enough disc space: need {} sectors at LBA {}, but audio boundary at {}",
                sectors_needed, free_start, audio_boundary
            )));
        }

        Ok(free_start)
    }
}

// TrackedDisc write methods
impl Iso9660 {
    pub fn patch_file_entry_tracked(
        &self,
        disc: &mut TrackedDisc,
        file_name: &str,
        new_lba: Option<u32>,
        new_size: Option<u32>,
    ) -> Result<(), DiscError> {
        if new_lba.is_none() && new_size.is_none() {
            return Ok(());
        }

        let dir_lba = self.pvd.root_directory_lba;
        let dir_size = self.pvd.root_directory_size;
        let dir_data = disc.extract_file(dir_lba, dir_size)?;

        let mut offset = 0usize;
        while offset < dir_size as usize {
            let record_len = dir_data[offset] as usize;
            if record_len == 0 {
                let next_sector = (offset / USER_DATA_SIZE + 1) * USER_DATA_SIZE;
                if next_sector >= dir_size as usize {
                    break;
                }
                offset = next_sector;
                continue;
            }
            if offset + record_len > dir_data.len() {
                break;
            }

            let name_len = dir_data[offset + 32] as usize;
            if name_len > 1 {
                let name_bytes = &dir_data[offset + 33..offset + 33 + name_len];
                let raw = String::from_utf8_lossy(name_bytes).to_string();
                let clean = raw.split(';').next().unwrap_or(&raw);

                if clean.eq_ignore_ascii_case(file_name) {
                    let sector_idx = offset / USER_DATA_SIZE;
                    let offset_in_sector = offset % USER_DATA_SIZE;
                    let sector_lba = dir_lba as usize + sector_idx;

                    let mut sector = disc.read_user_data(sector_lba)?.to_vec();

                    if let Some(lba) = new_lba {
                        let lba_off = offset_in_sector + 2;
                        sector[lba_off..lba_off + 4]
                            .copy_from_slice(&lba.to_le_bytes());
                        sector[lba_off + 4..lba_off + 8]
                            .copy_from_slice(&lba.to_be_bytes());
                    }

                    if let Some(size) = new_size {
                        let size_off = offset_in_sector + 10;
                        sector[size_off..size_off + 4]
                            .copy_from_slice(&size.to_le_bytes());
                        sector[size_off + 4..size_off + 8]
                            .copy_from_slice(&size.to_be_bytes());
                    }

                    disc.write_user_data_at(sector_lba, &sector, "ISO9660:rootdir")?;
                    return Ok(());
                }
            }

            offset += record_len;
        }

        Err(DiscError::IsoParse(format!(
            "File '{}' not found in root directory",
            file_name
        )))
    }

    /// 루트 디렉토리에 새 파일 엔트리 추가.
    ///
    /// 디렉토리 마지막 섹터의 빈 공간에 ISO 9660 엔트리를 삽입.
    /// 공간 부족 시 에러.
    pub fn add_file_entry_tracked(
        &self,
        disc: &mut TrackedDisc,
        file_name: &str,
        lba: u32,
        size: u32,
    ) -> Result<(), DiscError> {
        let dir_lba = self.pvd.root_directory_lba;
        let dir_size = self.pvd.root_directory_size;
        let dir_sectors = (dir_size as usize).div_ceil(USER_DATA_SIZE);

        // ISO 9660 파일명 (;1 버전 접미사)
        let iso_name = if file_name.contains(';') {
            file_name.to_string()
        } else {
            format!("{};1", file_name)
        };
        let name_bytes = iso_name.as_bytes();
        let name_len = name_bytes.len();
        let mut rec_len = 33 + name_len;
        if rec_len % 2 != 0 {
            rec_len += 1; // 짝수 정렬
        }

        // 디렉토리 섹터를 역순으로 탐색하여 빈 공간 찾기
        for sec_idx in (0..dir_sectors).rev() {
            let sector_lba = dir_lba as usize + sec_idx;
            let sector = disc.read_user_data(sector_lba)?.to_vec();

            // 이 섹터에서 마지막 엔트리 끝 위치 찾기
            let mut offset = 0usize;
            while offset < USER_DATA_SIZE {
                let entry_len = sector[offset] as usize;
                if entry_len == 0 {
                    break;
                }
                offset += entry_len;
            }

            let remaining = USER_DATA_SIZE - offset;
            if remaining >= rec_len {
                // 빈 공간 발견 — 엔트리 작성
                let mut new_sector = sector;

                // ISO 9660 디렉토리 레코드 구성
                let rec = &mut new_sector[offset..offset + rec_len];
                rec[0] = rec_len as u8;
                rec[1] = 0; // extended attribute length
                rec[2..6].copy_from_slice(&lba.to_le_bytes());
                rec[6..10].copy_from_slice(&lba.to_be_bytes());
                rec[10..14].copy_from_slice(&size.to_le_bytes());
                rec[14..18].copy_from_slice(&size.to_be_bytes());
                // recording date (1998-02-26 임의)
                rec[18..25].copy_from_slice(&[0x62, 0x02, 0x1A, 0x01, 0x0F, 0x22, 0x24]);
                rec[25] = 0; // file flags
                rec[26] = 0; // file unit size
                rec[27] = 0; // interleave gap
                rec[28..30].copy_from_slice(&1u16.to_le_bytes());
                rec[30..32].copy_from_slice(&1u16.to_be_bytes());
                rec[32] = name_len as u8;
                rec[33..33 + name_len].copy_from_slice(name_bytes);

                disc.write_user_data_at(sector_lba, &new_sector, "ISO9660:rootdir")?;
                return Ok(());
            }
        }

        Err(DiscError::IsoParse(format!(
            "루트 디렉토리에 '{}' 엔트리 추가 공간 부족 ({}바이트 필요)",
            file_name, rec_len
        )))
    }

    pub fn patch_file_size_tracked(
        &self,
        disc: &mut TrackedDisc,
        file_name: &str,
        new_size: u32,
    ) -> Result<(), DiscError> {
        self.patch_file_entry_tracked(disc, file_name, None, Some(new_size))
    }

    pub fn relocate_file_tracked(
        &self,
        disc: &mut TrackedDisc,
        file_name: &str,
        data: &[u8],
    ) -> Result<u32, DiscError> {
        let sectors_needed =
            data.len().div_ceil(USER_DATA_SIZE) as u32;
        let new_lba = self.find_free_region(disc.disc(), sectors_needed)?;

        let label = format!("{}:relocate", file_name);
        disc.write_file_at(new_lba, data, &label)?;
        self.patch_file_entry_tracked(disc, file_name, Some(new_lba), Some(data.len() as u32))?;

        Ok(new_lba)
    }
}

//! CD-ROM Mode 1 sector EDC/ECC computation.
//!
//! Based on Neill Corlett's ecm.c (GPLv2) algorithm.
//! EDC: CD-ROM CRC-32 variant (polynomial 0xD8018001)
//! ECC: Reed-Solomon Product Code (ECMA-130), P-parity + Q-parity

use std::sync::LazyLock;

static TABLES: LazyLock<EdcEccTables> = LazyLock::new(EdcEccTables::new);

/// 전역 EdcEccTables 싱글턴 참조.
pub fn tables() -> &'static EdcEccTables {
    &TABLES
}

pub struct EdcEccTables {
    ecc_f_lut: [u8; 256],
    ecc_b_lut: [u8; 256],
    edc_lut: [u32; 256],
}

impl Default for EdcEccTables {
    fn default() -> Self {
        Self::new()
    }
}

impl EdcEccTables {
    pub fn new() -> Self {
        let mut ecc_f_lut = [0u8; 256];
        let mut ecc_b_lut = [0u8; 256];
        let mut edc_lut = [0u32; 256];

        for i in 0u32..256 {
            let j = ((i << 1) ^ (if i & 0x80 != 0 { 0x11D } else { 0 })) & 0xFF;
            ecc_f_lut[i as usize] = j as u8;
            ecc_b_lut[(i ^ j) as usize] = i as u8;

            let mut edc = i;
            for _ in 0..8 {
                edc = if edc & 1 != 0 {
                    (edc >> 1) ^ 0xD8018001
                } else {
                    edc >> 1
                };
            }
            edc_lut[i as usize] = edc;
        }

        Self { ecc_f_lut, ecc_b_lut, edc_lut }
    }

    fn compute_edc(&self, data: &[u8], init: u32) -> u32 {
        let mut edc = init;
        for &byte in data {
            edc = (edc >> 8) ^ self.edc_lut[((edc ^ byte as u32) & 0xFF) as usize];
        }
        edc
    }

    fn ecc_compute_block(
        &self,
        src: &[u8],
        major_count: usize,
        minor_count: usize,
        major_mult: usize,
        minor_inc: usize,
        dest: &mut [u8],
    ) {
        let size = major_count * minor_count;
        for major in 0..major_count {
            let mut index = (major >> 1) * major_mult + (major & 1);
            let mut ecc_a: u8 = 0;
            let mut ecc_b: u8 = 0;
            for _ in 0..minor_count {
                let temp = if index < src.len() { src[index] } else { 0 };
                index += minor_inc;
                if index >= size {
                    index -= size;
                }
                ecc_a ^= temp;
                ecc_b ^= temp;
                ecc_a = self.ecc_f_lut[ecc_a as usize];
            }
            ecc_a = self.ecc_b_lut[(self.ecc_f_lut[ecc_a as usize] ^ ecc_b) as usize];
            dest[major] = ecc_a;
            dest[major + major_count] = ecc_a ^ ecc_b;
        }
    }

    pub fn regenerate_sector(&self, sector: &mut [u8]) -> anyhow::Result<()> {
        anyhow::ensure!(sector.len() >= 2352, "sector too small: {} < 2352", sector.len());
        anyhow::ensure!(sector[0x00F] == 0x01, "not a Mode 1 sector (mode byte: 0x{:02X})", sector[0x00F]);

        sector[0x814..0x81C].fill(0);

        let edc = self.compute_edc(&sector[0x000..0x810], 0);
        sector[0x810..0x814].copy_from_slice(&edc.to_le_bytes());

        let saved_addr = [sector[0x0C], sector[0x0D], sector[0x0E], sector[0x0F]];
        sector[0x0C..0x10].fill(0);

        sector[0x81C..0x81C + 172].fill(0);
        sector[0x8C8..0x8C8 + 104].fill(0);

        let mut p_parity = [0u8; 172];
        self.ecc_compute_block(&sector[0x0C..0x0C + 86 * 24], 86, 24, 2, 86, &mut p_parity);
        sector[0x81C..0x81C + 172].copy_from_slice(&p_parity);

        let mut q_parity = [0u8; 104];
        self.ecc_compute_block(&sector[0x0C..0x0C + 52 * 43], 52, 43, 86, 88, &mut q_parity);
        sector[0x8C8..0x8C8 + 104].copy_from_slice(&q_parity);

        sector[0x0C..0x10].copy_from_slice(&saved_addr);
        Ok(())
    }

    pub fn verify_sector_edc(&self, sector: &[u8]) -> bool {
        if sector.len() < 2352 || sector[0x00F] != 0x01 {
            return false;
        }
        let computed = self.compute_edc(&sector[0x000..0x810], 0);
        let stored = u32::from_le_bytes([
            sector[0x810], sector[0x811], sector[0x812], sector[0x813],
        ]);
        computed == stored
    }

    pub fn regenerate_all_sectors(&self, bin: &mut [u8], data_sector_count: usize) -> anyhow::Result<usize> {
        let mut count = 0;
        for i in 0..data_sector_count {
            let start = i * 2352;
            if start + 2352 > bin.len() {
                break;
            }
            if bin[start + 0x00F] == 0x01 {
                self.regenerate_sector(&mut bin[start..start + 2352])?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// 지정된 섹터 LBA만 EDC/ECC 재생성.
    pub fn regenerate_sectors(&self, bin: &mut [u8], lbas: &[usize]) -> anyhow::Result<usize> {
        let mut count = 0;
        for &lba in lbas {
            let start = lba * 2352;
            if start + 2352 > bin.len() {
                continue;
            }
            if bin[start + 0x00F] == 0x01 {
                self.regenerate_sector(&mut bin[start..start + 2352])?;
                count += 1;
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
#[path = "edc_ecc_tests.rs"]
mod tests;

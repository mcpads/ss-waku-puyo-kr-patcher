//! Saturn IP.BIN header parser.
//!
//! The first 256 bytes of sector 0's user data contain the Saturn disc header.

use super::sector::DiscError;

pub const SATURN_MAGIC: &str = "SEGA SEGASATURN ";
pub const SATURN_HEADER_SIZE: usize = 256;

#[derive(Debug, Clone)]
pub struct SaturnHeader {
    pub hardware_id: String,
    pub maker_id: String,
    pub product_number: String,
    pub version: String,
    pub release_date: String,
    pub device_info: String,
    pub area_code: String,
    pub game_title: String,
    pub ip_size: u32,
    pub first_read_addr: u32,
    pub first_read_size: u32,
}

impl SaturnHeader {
    pub fn parse(sector0_user_data: &[u8]) -> Result<Self, DiscError> {
        if sector0_user_data.len() < SATURN_HEADER_SIZE {
            return Err(DiscError::HeaderParse(format!(
                "user data too short: {} bytes (need at least {SATURN_HEADER_SIZE})",
                sector0_user_data.len()
            )));
        }

        let read_str = |offset: usize, len: usize| -> String {
            String::from_utf8_lossy(&sector0_user_data[offset..offset + len])
                .trim()
                .to_string()
        };

        let read_be_u32 = |offset: usize| -> u32 {
            u32::from_be_bytes([
                sector0_user_data[offset],
                sector0_user_data[offset + 1],
                sector0_user_data[offset + 2],
                sector0_user_data[offset + 3],
            ])
        };

        Ok(SaturnHeader {
            hardware_id: read_str(0x00, 16),
            maker_id: read_str(0x10, 16),
            product_number: read_str(0x20, 10),
            version: read_str(0x2A, 6),
            release_date: read_str(0x30, 8),
            device_info: read_str(0x38, 8),
            area_code: read_str(0x40, 8),
            game_title: read_str(0x60, 128),
            ip_size: read_be_u32(0xE0),
            first_read_addr: read_be_u32(0xF0),
            first_read_size: read_be_u32(0xF4),
        })
    }

    pub fn is_valid(&self) -> bool {
        self.hardware_id == SATURN_MAGIC.trim()
    }
}

impl std::fmt::Display for SaturnHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Hardware ID:    {}", self.hardware_id)?;
        writeln!(f, "Maker ID:       {}", self.maker_id)?;
        writeln!(f, "Product Number: {}", self.product_number)?;
        writeln!(f, "Version:        {}", self.version)?;
        writeln!(f, "Release Date:   {}", self.release_date)?;
        writeln!(f, "Device Info:    {}", self.device_info)?;
        writeln!(f, "Area Code:      {}", self.area_code)?;
        writeln!(f, "Game Title:     {}", self.game_title)?;
        writeln!(f, "IP Size:        0x{:08X}", self.ip_size)?;
        writeln!(f, "1st Read Addr:  0x{:08X}", self.first_read_addr)?;
        write!(f, "1st Read Size:  0x{:08X}", self.first_read_size)
    }
}

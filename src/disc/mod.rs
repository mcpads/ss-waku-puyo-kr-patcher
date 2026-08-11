//! Disc image parsing for Sega Saturn BIN/CUE images.
//!
//! - [`sector::DiscImage`] -- raw 2352-byte sector access over a BIN file.
//! - [`ip_bin::SaturnHeader`] -- Saturn IP.BIN header parser (sector 0).
//! - [`iso9660::Iso9660`] -- ISO 9660 filesystem parser.

pub mod bps;
pub mod edc_ecc;
pub mod ip_bin;
pub mod iso9660;
pub mod sector;
#[cfg(test)]
pub(crate) mod test_helpers;
pub mod tracked;
pub mod tracked_regions;

pub use ip_bin::SaturnHeader;
pub use iso9660::{DirectoryEntry, Iso9660, PrimaryVolumeDescriptor};
pub use sector::{DiscError, DiscImage};
pub use tracked::TrackedDisc;

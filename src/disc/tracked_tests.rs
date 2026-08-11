use super::*;
use crate::disc::sector::{RAW_SECTOR_SIZE, USER_DATA_SIZE};

#[test]
fn selective_edc_ecc_fails_on_overlapping_write_regions() {
    let disc = DiscImage::from_bytes(vec![0; RAW_SECTOR_SIZE * 4]).unwrap();
    let mut tracked = TrackedDisc::new(disc);

    tracked
        .write_file_at(1, &[0x11; USER_DATA_SIZE], "first")
        .unwrap();
    tracked
        .write_file_at(1, &[0x22; USER_DATA_SIZE], "second")
        .unwrap();

    let err = tracked
        .regenerate_edc_ecc_selective()
        .unwrap_err()
        .to_string();
    assert!(err.contains("Sector region collisions detected"));
    assert!(err.contains("first"));
    assert!(err.contains("second"));
}

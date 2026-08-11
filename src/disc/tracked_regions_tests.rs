use super::*;

#[test]
fn no_overlap_passes() {
    let mut tracker = SectorRegionTracker::new();
    tracker.register(10, 5, "label_a");
    tracker.register(20, 5, "label_b");
    assert!(tracker.check().is_ok());
}

#[test]
fn overlap_different_labels_fails() {
    let mut tracker = SectorRegionTracker::new();
    tracker.register(10, 5, "label_a"); // sectors 10-14
    tracker.register(13, 5, "label_b"); // sectors 13-17, overlaps with label_a
    assert!(tracker.check().is_err());
}

#[test]
fn same_label_overlap_ok() {
    let mut tracker = SectorRegionTracker::new();
    tracker.register(10, 5, "label_a");
    tracker.register(13, 5, "label_a"); // same label, overlap is OK
    assert!(tracker.check().is_ok());
}

#[test]
fn adjacent_no_overlap() {
    let mut tracker = SectorRegionTracker::new();
    tracker.register(10, 5, "label_a"); // sectors 10-14
    tracker.register(15, 5, "label_b"); // sectors 15-19, adjacent
    assert!(tracker.check().is_ok());
}

#[test]
fn single_region_always_ok() {
    let mut tracker = SectorRegionTracker::new();
    tracker.register(0, 100, "only_one");
    assert!(tracker.check().is_ok());
}

#[test]
fn empty_tracker_ok() {
    let tracker = SectorRegionTracker::new();
    assert!(tracker.check().is_ok());
    assert!(tracker.is_empty());
}

#[test]
fn zero_sector_count_ignored() {
    let mut tracker = SectorRegionTracker::new();
    tracker.register(10, 0, "zero");
    // zero sector_count is skipped in register()
    assert_eq!(tracker.len(), 0);
}

#[test]
fn multiple_overlaps_detected() {
    let mut tracker = SectorRegionTracker::new();
    tracker.register(10, 10, "a"); // 10-19
    tracker.register(15, 10, "b"); // 15-24, overlaps a
    tracker.register(20, 10, "c"); // 20-29, overlaps b
    let err = tracker.check().unwrap_err();
    // Should detect at least one overlap
    assert!(err.contains("OVERLAP"));
}

#[test]
fn display_format() {
    let region = SectorRegion {
        start_lba: 0x100,
        sector_count: 5,
        label: "test".to_string(),
    };
    let s = format!("{}", region);
    assert!(s.contains("0x0100"));
    assert!(s.contains("test"));
}

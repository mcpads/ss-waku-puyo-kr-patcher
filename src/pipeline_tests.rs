use super::*;

#[test]
fn generate_cue_basic() {
    let cue = generate_cue_content(
        "patched.bin",
        "/original/roms/Track 2.bin",
    );
    assert!(cue.contains("patched.bin"));
    assert!(cue.contains("TRACK 01 MODE1/2352"));
    assert!(cue.contains("/original/roms/Track 2.bin"));
    assert!(cue.contains("TRACK 02 AUDIO"));
    assert!(cue.contains("INDEX 00 00:00:00"));
    assert!(cue.contains("INDEX 01 00:02:01"));
}

#[test]
fn generate_cue_format_structure() {
    let cue = generate_cue_content("game.bin", "audio.bin");
    let lines: Vec<&str> = cue.lines().collect();

    assert_eq!(lines.len(), 7, "CUE should have exactly 7 lines");
    assert_eq!(lines[0], "FILE \"game.bin\" BINARY");
    assert_eq!(lines[1], "  TRACK 01 MODE1/2352");
    assert_eq!(lines[2], "    INDEX 01 00:00:00");
    assert_eq!(lines[3], "FILE \"audio.bin\" BINARY");
    assert_eq!(lines[4], "  TRACK 02 AUDIO");
    assert_eq!(lines[5], "    INDEX 00 00:00:00");
    assert_eq!(lines[6], "    INDEX 01 00:02:01");
}

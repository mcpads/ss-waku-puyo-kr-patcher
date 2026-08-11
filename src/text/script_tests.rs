use super::*;

#[test]
fn script_entry_roundtrip_json() {
    let entry = ScriptEntry {
        id: "BTL_COM_P000".into(),
        offset: "0x0090".into(),
        raw_hex: "FF 0F 3F 2C".into(),
        text: "アルル".into(),
        ko: None,
        status: TranslationStatus::default(),
        review_status: ReviewStatus::default(),
        notes: String::new(),
        replacements: Vec::new(),
        no_pad: false,
        preserve_full: true,
    };
    let dump = ScriptDump {
        source: "BTL_COM.MES".into(),
        source_md5: "abc123".into(),
        entries: vec![entry],
        filtered: vec![],
    };
    let json = serde_json::to_string_pretty(&dump).unwrap();
    let parsed: ScriptDump = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.source, "BTL_COM.MES");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].id, "BTL_COM_P000");
    assert!(parsed.entries[0].ko.is_none());
    assert_eq!(parsed.entries[0].status, TranslationStatus::Untranslated);
    assert_eq!(parsed.entries[0].review_status, ReviewStatus::NotReviewed);
    assert!(parsed.entries[0].preserve_full);
}

#[test]
fn manual_review_status_serde_and_roundtrip() {
    let json = r#""manual_approved""#;
    let status: ReviewStatus = serde_json::from_str(json).unwrap();
    assert_eq!(status, ReviewStatus::ManualApproved);

    let raw = r#"{
        "id":"T1","offset":"0x0","raw_hex":"FF 00","text":"なし{ctrl:FF00}",
        "ko":"없음{ctrl:FF00}","status":"done","review_status":"human_decision","notes":""
    }"#;
    let entry: ScriptEntry = serde_json::from_str(raw).unwrap();
    assert_eq!(entry.review_status, ReviewStatus::HumanDecision);
    assert!(
        serde_json::to_string(&entry)
            .unwrap()
            .contains("review_status")
    );
}

#[test]
fn translation_status_serde() {
    let json = r#""needs_review""#;
    let s: TranslationStatus = serde_json::from_str(json).unwrap();
    assert_eq!(s, TranslationStatus::NeedsReview);

    let json = r#""done""#;
    let s: TranslationStatus = serde_json::from_str(json).unwrap();
    assert_eq!(s, TranslationStatus::Done);
}

#[test]
fn filtered_skipped_when_empty() {
    let dump = ScriptDump {
        source: "TEST.MES".into(),
        source_md5: "000".into(),
        entries: vec![],
        filtered: vec![],
    };
    let json = serde_json::to_string(&dump).unwrap();
    assert!(!json.contains("filtered"));
}

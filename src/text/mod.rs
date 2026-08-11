//! Text extraction and patching for Waku Waku Puyo Puyo Dungeon.
//!
//! MES 파일 파싱, 타일 인덱스 ↔ 문자 매핑, 번역 JSON 생성.

pub mod encoder;
pub mod glyph;
pub mod mes;
pub mod overflow;
pub mod scan;
pub mod script;
pub mod sjis;

pub use encoder::{
    apply_mes_patches, apply_seq_patches,
    apply_seq_patches_choice_append, apply_seq_patches_choice_block,
    apply_seq_patches_choice_block_audited, apply_seq_patches_choice_block_with_geometry,
    apply_seq_patches_explicit_text_append,
    apply_seq_patches_menu_append, apply_seq_patches_menu_append_with_external_continuation,
    encode_tokens, parse_ko_tokens, PatchEntry, SeqChoiceAppendReport,
    SeqChoiceRelocationReport, SeqExplicitTextAppendReport, SeqMenuAppendReport,
    SeqMenuExternalContinuation, SeqPointerRelocation, SeqRelocationReport, TextToken,
};
pub use glyph::GlyphTable;
pub use mes::parse_mes;
pub use scan::{filter_mes_names, scan_translations, ScanResult};
pub use script::{
    bytes_to_hex, format_control, ReviewStatus, ScriptDump, ScriptEntry, TranslationStatus,
};

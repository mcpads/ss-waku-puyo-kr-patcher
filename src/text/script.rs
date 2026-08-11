use serde::{Deserialize, Serialize};

/// 하나의 MES 파일에서 추출한 전체 스크립트
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptDump {
    pub source: String,
    pub source_md5: String,
    pub entries: Vec<ScriptEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filtered: Vec<ScriptEntry>,
}

/// 번역 항목의 상태
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TranslationStatus {
    #[default]
    Untranslated,
    NeedsReview,
    NeedsHumanReview,
    Done,
}

/// 엔트리별 수동 JP-KR 검수 상태. 번역 존재 상태와 독립적으로 관리한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    #[default]
    NotReviewed,
    ManualApproved,
    ChangeRequired,
    HumanDecision,
    ContextRequired,
}

impl ReviewStatus {
    fn is_not_reviewed(&self) -> bool {
        *self == Self::NotReviewed
    }
}

/// 하나의 번역 가능 텍스트 항목
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptEntry {
    pub id: String,
    pub offset: String,
    pub raw_hex: String,
    pub text: String,
    pub ko: Option<String>,
    #[serde(default)]
    pub status: TranslationStatus,
    #[serde(default, skip_serializing_if = "ReviewStatus::is_not_reviewed")]
    pub review_status: ReviewStatus,
    pub notes: String,
    /// raw_hex 직접 치환용 JP→KR 글자 매핑.
    /// 설정 시 encode_tokens 대신 raw_hex에서 JP 타일코드를 KR로 1:1 교체.
    /// FF0F 모드 혼합 엔트리 등 encode_tokens로 처리 불가한 경우 사용.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replacements: Vec<[String; 2]>,
    /// true이면 공백 패딩 없이 FF00 직후 종료.
    /// 게임 엔진이 다른 문자열과 연결 렌더링하는 엔트리에 사용.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_pad: bool,
    /// 고정 슬롯 초과 시에도 전체 번역 보존을 우선하는 데이터 주도 정책.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preserve_full: bool,
}

/// 제어코드를 {ctrl:XXXX} 또는 {ctrl:XXXX:YYYY:...} 형식으로 포맷
pub fn format_control(code: u16, params: &[u16]) -> String {
    if params.is_empty() {
        format!("{{ctrl:{:04X}}}", code)
    } else {
        let param_str: Vec<String> = params.iter().map(|p| format!("{:04X}", p)).collect();
        format!("{{ctrl:{:04X}:{}}}", code, param_str.join(":"))
    }
}

/// 바이트 슬라이스를 공백 구분 hex 문자열로 변환
pub fn bytes_to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        write!(s, "{:02X}", b).unwrap();
    }
    s
}

#[cfg(test)]
#[path = "script_tests.rs"]
mod tests;

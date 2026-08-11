//! 번역 텍스트 줄 너비 / 줄 수 오버플로우 검사.
//!
//! 게임 텍스트 박스 한 줄 = 18타일 (16×16px 글리프 기준).
//! 각 문자·공백·{tile:XXXX} = 1타일, {ctrl:...} = 0타일.
//!
//! 18타일의 근거는 세 가지다. JP 원문이 MES 대사 표면에서 18타일 줄을 81줄
//! 사용하고, 대사 박스 내부 배경이 화면 x `26..325`인데 텍스트가 x `32`에서
//! 시작하므로 18타일(x `320`까지)이 박스 안에 들어가며, FF02 줄바꿈 핸들러
//! `sub_0600B97C`에는 폭 검사도 폭 상수도 없다. 19타일은 x `336`으로 박스를
//! 벗어나며 실제로 `OPEN_R_MES_P072`에서 우측 여백을 침범했다.

use crate::text::script::ScriptDump;

/// 게임 텍스트 박스 기본 줄 너비 (타일 수)
pub const DEFAULT_LINE_WIDTH: usize = 18;

/// END 씬 줄 너비.
///
/// 기본 폭과 같지만, `--max-width`를 낮춰 진단할 때도 END 표면은 JP 원본이
/// 실제로 쓰는 18타일을 유지한다.
pub const END_LINE_WIDTH: usize = 18;

/// MENU `[Z]설명` 표면 줄 너비.
///
/// 설명 박스 내부는 화면 x `18..333`이고 텍스트는 x `24`에서 시작한다. 19타일은
/// x `328`에서 끝나 박스 안이고(우측 여백 5px), 20타일은 x `344`로 11px 벗어난다.
/// 대사 박스보다 좌우로 8px씩 넓고 텍스트도 8px 왼쪽에서 시작하므로 정확히 한 칸
/// 더 들어간다. 런타임 설정 탭 설명 화면의 픽셀 실측 결과다.
pub const MENU_LINE_WIDTH: usize = 19;

/// MENU 설명 박스가 한 페이지에 표시하는 줄 수.
///
/// 따라서 한 페이지 예산은 `MENU_LINE_WIDTH * MENU_PAGE_LINES` = 38타일이다.
pub const MENU_PAGE_LINES: usize = 2;

/// MENU 설명의 페이지 전환을 일으키는 공유 접미 블록 토큰.
///
/// MENU 엔트리 본문에는 `FF05`가 한 번도 없지만 설명은 실제로 다중 페이지다.
/// 페이지 제어가 엔트리 밖 공유 블록에 있기 때문이다. `FF01`은 goto,
/// `FF08`은 복귀주소를 push하는 call이고, 아래 두 목적지만 본문 없이
/// `FF05`를 담은 페이지 전환 블록이다.
///
/// - `00219C00` = `FF0A FF04:0002 FF05:0770 FF1D:… FF0A FF09` — 넘긴 뒤 **계속**
/// - `00219C18` = `FF0A FF04:0002 FF05:FF70 FF00` — 넘긴 뒤 **종료**
///
/// 번역 코퍼스에 나타나는 다른 7개 `FF01`/`FF08` 목적지는 글리프 17~38개를 가진
/// 공유 문구 조각이며 `FF05`가 없다. 페이지가 아니므로 여기 넣지 않는다.
const MENU_PAGE_BREAK_TOKENS: [&str; 2] = ["{ctrl:FF08:00219C00}", "{ctrl:FF01:00219C18}"];

// ---------------------------------------------------------------------------
// Line measurement
// ---------------------------------------------------------------------------

/// 측정된 한 줄의 정보.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineInfo {
    /// 표시 타일 수 (글자 + 공백 + tile 태그)
    pub tile_count: usize,
    /// 제어코드 제거 후 표시 텍스트
    pub display_text: String,
}

/// ko 텍스트를 줄 단위로 분리하고 각 줄의 타일 수를 측정.
///
/// - `\n`, `{ctrl:FF02}`, `{ctrl:FF00}` → 줄 구분
/// - `{ctrl:FF05}` 이후 → 무시 (엔트리 종료)
/// - `{ctrl:...}` → 0타일
/// - `{tile:XXXX}` → 1타일
/// - 일반 문자 → 1타일
pub fn measure_lines(text: &str) -> Vec<LineInfo> {
    // FF05/FF00 종료자 이전까지만
    let text = truncate_at_terminator(text);

    let segments = split_on_line_breaks(text);

    segments
        .into_iter()
        .map(|seg| {
            let (tile_count, display) = count_tiles(&seg);
            LineInfo {
                tile_count,
                display_text: display,
            }
        })
        .collect()
}

/// FFFF 종료자 위치 찾기 (파라미터 포함 형태도 매치).
/// FF05는 페이지 구분이므로 여기서 처리하지 않음 (split_on_line_breaks에서 처리).
fn truncate_at_terminator(text: &str) -> &str {
    if let Some(pos) = text.find("{ctrl:FFFF") {
        return &text[..pos];
    }
    text
}

/// 줄바꿈 구분: \n, {ctrl:FF02}, {ctrl:FF00}, {ctrl:FF05...} (파라미터 포함)
fn split_on_line_breaks(text: &str) -> Vec<String> {
    // 먼저 \n으로 분리
    let mut segments: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();

    // 정확 매치 구분자: {ctrl:FF02}, {ctrl:FF00}, MENU 페이지 전환 블록
    let exact_separators: Vec<&str> = ["{ctrl:FF02}", "{ctrl:FF00}"]
        .into_iter()
        .chain(MENU_PAGE_BREAK_TOKENS)
        .collect();
    for sep in exact_separators {
        let mut next = Vec::new();
        for s in &segments {
            for part in s.split(sep) {
                next.push(part.to_string());
            }
        }
        segments = next;
    }

    // FF05 페이지 구분 (파라미터 포함: {ctrl:FF05:0770} 등)
    {
        let mut next = Vec::new();
        for s in &segments {
            let mut remaining = s.as_str();
            while let Some(pos) = remaining.find("{ctrl:FF05") {
                next.push(remaining[..pos].to_string());
                if let Some(end) = remaining[pos..].find('}') {
                    remaining = &remaining[pos + end + 1..];
                } else {
                    remaining = "";
                    break;
                }
            }
            next.push(remaining.to_string());
        }
        segments = next;
    }

    // 빈 trailing 줄 제거
    while segments.last().is_some_and(|l| l.is_empty()) {
        segments.pop();
    }
    if segments.is_empty() {
        segments.push(String::new());
    }
    segments
}

/// 세그먼트의 표시 타일 수와 표시 텍스트 계산.
fn count_tiles(segment: &str) -> (usize, String) {
    let mut tiles = 0usize;
    let mut display = String::new();
    let mut chars = segment.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch == '{' {
            // 태그 수집
            let mut tag = String::new();
            for c in chars.by_ref() {
                tag.push(c);
                if c == '}' {
                    break;
                }
            }
            if tag.starts_with("{tile:") {
                // tile 태그 = 1타일
                tiles += 1;
                display.push(' ');
            }
            // {ctrl:...} = 0타일, 표시하지 않음
        } else {
            chars.next();
            tiles += 1;
            display.push(ch);
        }
    }

    (tiles, display)
}

// ---------------------------------------------------------------------------
// Violation checking
// ---------------------------------------------------------------------------

/// 위반 종류.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViolationKind {
    /// 줄 너비 초과.
    LineOverflow {
        line_index: usize,
        tile_count: usize,
        limit: usize,
        line_text: String,
    },
}

/// 위반 정보.
#[derive(Debug, Clone)]
pub struct Violation {
    pub entry_id: String,
    pub source: String,
    pub kind: ViolationKind,
}

/// 단일 엔트리 검사.
///
/// `jp_text`가 주어지면 줄별로 `max(limit, JP 줄 타일수)`를 effective limit으로 사용.
/// (원문이 이미 넘는 경우 게임 자동 줄바꿈에 맡기므로 위반 아님)
pub fn check_entry(
    entry_id: &str,
    source: &str,
    ko_text: &str,
    max_width: usize,
    jp_text: Option<&str>,
) -> Vec<Violation> {
    let ko_lines = measure_lines(ko_text);
    let jp_lines = jp_text.map(measure_lines);
    let mut violations = Vec::new();

    for (i, line) in ko_lines.iter().enumerate() {
        let jp_tiles = jp_lines
            .as_ref()
            .and_then(|jl| jl.get(i))
            .map(|l| l.tile_count)
            .unwrap_or(0);
        let effective_limit = max_width.max(jp_tiles);

        if line.tile_count > effective_limit {
            violations.push(Violation {
                entry_id: entry_id.to_string(),
                source: source.to_string(),
                kind: ViolationKind::LineOverflow {
                    line_index: i,
                    tile_count: line.tile_count,
                    limit: effective_limit,
                    line_text: line.display_text.clone(),
                },
            });
        }
    }

    violations
}

/// 소스 파일명에 따른 줄 너비 결정.
/// END 씬은 JP 원본이 18타일까지 사용하므로 18타일 허용.
pub fn effective_width_for_source(source: &str, base_width: usize) -> usize {
    if source.starts_with("END_") {
        base_width.max(END_LINE_WIDTH)
    } else if source == "MENU.SEQ" {
        base_width.max(MENU_LINE_WIDTH)
    } else {
        base_width
    }
}

/// ScriptDump 전체 검사.
pub fn check_script(dump: &ScriptDump, max_width: usize) -> Vec<Violation> {
    check_script_lines(dump, max_width, true)
}

/// ScriptDump 전체를 지정 폭만으로 검사.
///
/// 원문의 기존 초과 폭을 허용하지 않는 소비 표면의 현재 코퍼스 검증에 사용한다.
pub fn check_script_at_fixed_width(dump: &ScriptDump, max_width: usize) -> Vec<Violation> {
    check_script_lines(dump, max_width, false)
}

fn check_script_lines(
    dump: &ScriptDump,
    max_width: usize,
    preserve_source_overflow: bool,
) -> Vec<Violation> {
    let width = effective_width_for_source(&dump.source, max_width);
    let mut violations = Vec::new();
    for entry in &dump.entries {
        if let Some(ko) = &entry.ko {
            if ko.is_empty() {
                continue;
            }
            let jp = if !preserve_source_overflow || entry.text.is_empty() {
                None
            } else {
                Some(entry.text.as_str())
            };
            violations.extend(check_entry(&entry.id, &dump.source, ko, width, jp));
        }
    }
    violations
}

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

/// 오버플로우 통계.
#[derive(Debug, Default)]
pub struct OverflowStats {
    pub total_entries: usize,
    pub total_lines: usize,
    pub overflow_lines: usize,
    pub overflow_entries: usize,
    pub max_tile_count: usize,
    /// (타일수, 줄 수) 분포
    pub tile_distribution: Vec<(usize, usize)>,
}

/// 통계 계산.
pub fn compute_stats(dumps: &[&ScriptDump], max_width: usize) -> OverflowStats {
    compute_stats_with_source_width(dumps, max_width, true)
}

/// 지정 폭만 적용한 오버플로우 통계.
pub fn compute_stats_at_fixed_width(
    dumps: &[&ScriptDump],
    max_width: usize,
) -> OverflowStats {
    compute_stats_with_source_width(dumps, max_width, false)
}

fn compute_stats_with_source_width(
    dumps: &[&ScriptDump],
    max_width: usize,
    preserve_source_overflow: bool,
) -> OverflowStats {
    let mut stats = OverflowStats::default();
    let mut dist: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();

    for dump in dumps {
        let width = effective_width_for_source(&dump.source, max_width);
        for entry in &dump.entries {
            let ko = match &entry.ko {
                Some(k) if !k.is_empty() => k,
                _ => continue,
            };
            stats.total_entries += 1;
            let ko_lines = measure_lines(ko);
            let jp_lines = if entry.text.is_empty() {
                None
            } else {
                Some(measure_lines(&entry.text))
            };
            stats.total_lines += ko_lines.len();

            let mut entry_overflow = false;
            for (i, line) in ko_lines.iter().enumerate() {
                *dist.entry(line.tile_count).or_default() += 1;
                if line.tile_count > stats.max_tile_count {
                    stats.max_tile_count = line.tile_count;
                }
                let jp_tiles = jp_lines
                    .as_ref()
                    .and_then(|jl| jl.get(i))
                    .map(|l| l.tile_count)
                    .unwrap_or(0);
                let effective = if preserve_source_overflow {
                    width.max(jp_tiles)
                } else {
                    width
                };
                if line.tile_count > effective {
                    stats.overflow_lines += 1;
                    entry_overflow = true;
                }
            }
            if entry_overflow {
                stats.overflow_entries += 1;
            }
        }
    }

    let mut sorted: Vec<_> = dist.into_iter().collect();
    sorted.sort_by_key(|&(k, _)| k);
    stats.tile_distribution = sorted;
    stats
}

#[cfg(test)]
#[path = "overflow_tests.rs"]
mod tests;

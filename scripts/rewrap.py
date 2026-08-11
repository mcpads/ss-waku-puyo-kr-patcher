"""번역 JSON의 ko 텍스트 줄바꿈 재배치.

게임 텍스트 박스 제약:
  - 줄당 최대 18타일 (16×16px 글리프)
  - 페이지당 최대 3줄 (FF05 구간)
  - 자동 줄바꿈 없음 — 초과 시 잔상 버그

18타일의 근거는 src/text/overflow.rs의 DEFAULT_LINE_WIDTH 주석이 소유한다.
두 값은 함께 움직여야 한다.

규칙:
  1. 어절(공백 기준) 단위로만 분리, 어절 중간 자르기 금지
  2. 개행 후 첫 문자가 공백이면 안 됨 (공백은 앞 어절 끝에 귀속)
  3. 「 또는 ( 로 시작하는 줄 앞의 \\n은 고정 (화자 교체)
  4. {ctrl:...} 제어코드는 0타일 (표시되지 않음)
  5. {tile:XXXX} 타일 태그는 1타일
  6. 일반 문자·공백 = 각 1타일
  7. {ctrl:FF05}·{ctrl:FFFF} 이후 텍스트는 무시 (종료자)
  8. 페이지(FF05 구간)당 표시 줄 수 ≤ 3
"""

import re
from typing import Optional

MAX_WIDTH = 18
MAX_PAGE_LINES = 3


# ---------------------------------------------------------------------------
# 타일 측정
# ---------------------------------------------------------------------------

def measure(text: str) -> int:
    """텍스트의 타일 수. {ctrl:...}=0, {tile:...}=1, 문자=1."""
    tiles = 0
    i = 0
    while i < len(text):
        if text[i] == '{':
            end = text.find('}', i)
            if end < 0:
                break
            tag = text[i:end + 1]
            if tag.startswith('{tile:'):
                tiles += 1
            # {ctrl:...} = 0
            i = end + 1
        else:
            tiles += 1
            i += 1
    return tiles


# ---------------------------------------------------------------------------
# 구조 분석
# ---------------------------------------------------------------------------

def split_body_tail(ko: str) -> tuple[str, str]:
    """FF05/FFFF 종료자 기준으로 본문/꼬리 분리.
    {ctrl:FF05:0770} 등 파라미터 포함 형태도 처리."""
    earliest = len(ko)
    for code in ['FF05', 'FFFF']:
        pattern = '{ctrl:' + code
        pos = ko.find(pattern)
        if pos >= 0 and pos < earliest:
            earliest = pos
    if earliest < len(ko):
        return ko[:earliest], ko[earliest:]
    return ko, ""


def is_fixed_break(line: str) -> bool:
    """이 줄 앞의 \\n이 고정인지. 「 또는 ( 로 시작하면 고정."""
    stripped = re.sub(r'\{ctrl:[^}]+\}', '', line).lstrip()
    return stripped.startswith('「') or stripped.startswith('(')


def get_page_line_counts(ko: str) -> list[int]:
    """FF05 구간별 표시 줄 수."""
    pages = re.split(r'\{ctrl:FF05[^}]*\}', ko)
    result = []
    for page in pages:
        if not page.strip():
            continue
        lines = page.replace('{ctrl:FF02}', '\n').replace('{ctrl:FF00}', '\n').split('\n')
        display = [
            l for l in lines
            if re.sub(r'\{ctrl:[^}]+\}', '', l).replace('{tile:0080}', ' ').strip()
        ]
        if display:
            result.append(len(display))
    return result


# ---------------------------------------------------------------------------
# 어절 토큰화
# ---------------------------------------------------------------------------

def tokenize_words(text: str) -> list[str]:
    """어절 단위 분리. 공백은 앞 어절 끝에 귀속 (줄 시작 공백 방지).

    예: "가나 다라 마바" → ["가나 ", "다라 ", "마바"]
    """
    words = []
    current = ""
    i = 0
    while i < len(text):
        if text[i] == '{':
            end = text.find('}', i)
            if end < 0:
                break
            current += text[i:end + 1]
            i = end + 1
        elif text[i] == ' ':
            current += ' '
            # 공백 뒤에 다음 문자가 오면 여기서 분리
            if i + 1 < len(text):
                words.append(current)
                current = ""
            i += 1
        else:
            current += text[i]
            i += 1
    if current:
        words.append(current)
    return words


# ---------------------------------------------------------------------------
# 그리디 래핑
# ---------------------------------------------------------------------------

def greedy_wrap(words: list[str], max_w: int) -> list[str]:
    """어절 단위 그리디 래핑. 줄 끝 trailing 공백 제거, 줄 시작 공백 제거."""
    lines = []
    cur = ""
    cur_t = 0
    for word in words:
        wt = measure(word)
        if cur_t + wt <= max_w:
            cur += word
            cur_t += wt
        else:
            if cur:
                lines.append(cur.rstrip(' '))
            cur = word.lstrip(' ')
            cur_t = measure(cur)
    if cur:
        lines.append(cur.rstrip(' '))
    return lines


# ---------------------------------------------------------------------------
# 엔트리 재줄바꿈
# ---------------------------------------------------------------------------

def _rewrap_page(page_text: str, max_w: int, max_page: int) -> Optional[str]:
    """단일 페이지(FF05 구간) 내 \\n 재배치."""
    orig_lines = page_text.split('\n')

    if not any(measure(l) > max_w for l in orig_lines):
        return None

    # 고정 break 식별
    fixed = set()
    for i in range(1, len(orig_lines)):
        if is_fixed_break(orig_lines[i]):
            fixed.add(i)

    # 블록 분리
    blocks = []
    current = [0]
    for i in range(1, len(orig_lines)):
        if i in fixed:
            blocks.append(current)
            current = [i]
        else:
            current.append(i)
    blocks.append(current)

    new_lines = list(orig_lines)
    changed = False

    for block_indices in blocks:
        block_lines = [new_lines[i] for i in block_indices]
        if not any(measure(l) > max_w for l in block_lines):
            continue

        combined = "".join(block_lines)
        words = tokenize_words(combined)
        if not words:
            continue

        wrapped = greedy_wrap(words, max_w)
        orig_count = len(block_indices)

        if len(wrapped) <= orig_count:
            for idx, bi in enumerate(block_indices):
                new_lines[bi] = wrapped[idx] if idx < len(wrapped) else ""
            changed = True
        else:
            # 줄 증가 — 페이지 표시 줄 수 확인
            # measure()>0인 줄만 표시 줄 (제어코드만 있는 줄은 0타일)
            display_count = sum(1 for l in new_lines if measure(l) > 0)
            wrapped_display = sum(1 for l in wrapped if measure(l) > 0)
            orig_display = sum(1 for l in block_lines if measure(l) > 0)
            extra = wrapped_display - orig_display
            if display_count + extra <= max_page:
                test_lines = list(new_lines)
                insert_at = block_indices[-1]
                for idx, bi in enumerate(block_indices):
                    test_lines[bi] = wrapped[idx] if idx < len(wrapped) else ""
                for j in range(orig_count, len(wrapped)):
                    test_lines.insert(insert_at + 1 + (j - orig_count), wrapped[j])
                new_lines = [l for l in test_lines if l != ""]
                changed = True
                break

    if not changed:
        return None

    final = [l for l in new_lines if l != ""]
    return '\n'.join(final)


def rewrap_ko(ko: str, max_w: int = MAX_WIDTH, max_page: int = MAX_PAGE_LINES) -> Optional[str]:
    """ko 텍스트의 \\n 위치를 재배치. 모든 FF05 페이지를 개별 처리.

    변경이 있으면 새 텍스트 반환, 변경 없으면 None.
    """
    # FF05 구간으로 분리 (구분자 보존)
    parts = re.split(r'(\{ctrl:FF05[^}]*\})', ko)
    # parts = [page1_text, "{ctrl:FF05:0770}", page2_text, "{ctrl:FF05:...}", ...]

    changed = False
    new_parts = []
    for i, part in enumerate(parts):
        if part.startswith('{ctrl:FF05'):
            new_parts.append(part)
            continue
        # 페이지 텍스트 — 재줄바꿈 시도
        result = _rewrap_page(part, max_w, max_page)
        if result is not None:
            new_parts.append(result)
            changed = True
        else:
            new_parts.append(part)

    if not changed:
        return None

    result = "".join(new_parts)
    if result == ko:
        return None

    # 최종 페이지 검증
    pages = get_page_line_counts(result)
    if any(p > max_page for p in pages):
        return None

    return result


# ---------------------------------------------------------------------------
# 배치 실행
# ---------------------------------------------------------------------------

def rewrap_file(filepath: str, max_w: int = MAX_WIDTH, max_page: int = MAX_PAGE_LINES) -> int:
    """JSON 파일 내 모든 엔트리 재줄바꿈. 수정된 엔트리 수 반환."""
    import json

    with open(filepath, encoding='utf-8') as f:
        data = json.load(f)

    modified = 0
    for entry in data['entries']:
        ko = entry.get('ko', '')
        if not ko:
            continue
        new_ko = rewrap_ko(ko, max_w, max_page)
        if new_ko is not None:
            entry['ko'] = new_ko
            modified += 1

    if modified > 0:
        with open(filepath, 'w', encoding='utf-8') as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
            f.write('\n')

    return modified


if __name__ == '__main__':
    import glob
    import sys

    dirs = [
        'assets/translations/scripts/needs_human_review',
        'assets/translations/seq/needs_human_review',
    ]
    max_iterations = 5
    total = 0

    for iteration in range(max_iterations):
        count = 0
        for d in dirs:
            for filepath in sorted(glob.glob(f'{d}/*.json')):
                count += rewrap_file(filepath)
        total += count
        if count == 0:
            break
        print(f"  패스 {iteration + 1}: {count}건")

    print(f"\n총 수정: {total}건")

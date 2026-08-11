"""rewrap.py 규칙 검증 테스트."""

import re
import pytest
from rewrap import (
    MAX_WIDTH,
    measure,
    split_body_tail,
    is_fixed_break,
    tokenize_words,
    greedy_wrap,
    rewrap_ko,
    get_page_line_counts,
)


# ===== measure =====

class TestMeasure:
    def test_plain_text(self):
        assert measure("가나다") == 3

    def test_space_counts_as_tile(self):
        assert measure("가 나") == 3  # 가, 공백, 나

    def test_ctrl_is_zero(self):
        assert measure("{ctrl:FF0F:3F2C}가나다") == 3

    def test_tile_is_one(self):
        assert measure("가{tile:0080}나") == 3

    def test_mixed(self):
        assert measure("{ctrl:FF06:0020:00B0}가나{tile:0080}다라") == 5

    def test_empty(self):
        assert measure("") == 0

    def test_only_ctrl(self):
        assert measure("{ctrl:FF0F:3F2C}{ctrl:FF06:0020:00B0}") == 0

    def test_multiple_tiles(self):
        assert measure("{tile:0080}{tile:0080}") == 2


# ===== split_body_tail =====

class TestSplitBodyTail:
    def test_ff05(self):
        body, tail = split_body_tail("가나다{ctrl:FF05:0770}{ctrl:FF00}")
        assert body == "가나다"
        assert tail == "{ctrl:FF05:0770}{ctrl:FF00}"

    def test_ffff(self):
        body, tail = split_body_tail("가나{ctrl:FFFF}")
        assert body == "가나"
        assert tail == "{ctrl:FFFF}"

    def test_no_terminator(self):
        body, tail = split_body_tail("가나다")
        assert body == "가나다"
        assert tail == ""

    def test_ff05_before_ffff(self):
        body, tail = split_body_tail("가{ctrl:FF05}나{ctrl:FFFF}")
        assert body == "가"
        assert tail == "{ctrl:FF05}나{ctrl:FFFF}"


# ===== is_fixed_break =====

class TestIsFixedBreak:
    def test_dialogue_start(self):
        assert is_fixed_break("「안녕하세요") is True

    def test_dialogue_with_ctrl(self):
        assert is_fixed_break("{ctrl:FF1A}「안녕") is True

    def test_parenthesis(self):
        assert is_fixed_break("(혼잣말)") is True

    def test_continuation(self):
        assert is_fixed_break(" 나머지 대사") is False

    def test_name_line(self):
        assert is_fixed_break("키키모라") is False

    def test_empty(self):
        assert is_fixed_break("") is False


# ===== tokenize_words =====

class TestTokenizeWords:
    def test_basic(self):
        words = tokenize_words("가나 다라 마바")
        assert words == ["가나 ", "다라 ", "마바"]

    def test_no_leading_space(self):
        """어절 시작에 공백이 오면 안 됨 (앞 어절에 귀속)."""
        words = tokenize_words("가 나 다")
        for word in words[1:]:
            assert not word.startswith(' '), f"어절 '{word}'이 공백으로 시작"

    def test_with_ctrl(self):
        words = tokenize_words("{ctrl:FF0F}가나 다라")
        assert measure(words[0]) <= 3  # {ctrl:...}은 0타일

    def test_with_tile(self):
        words = tokenize_words("가{tile:0080}나")
        # tile:0080은 공백 역할이 아니라 태그 — 같은 어절에 포함
        combined = "".join(words)
        assert combined == "가{tile:0080}나"

    def test_trailing_space(self):
        words = tokenize_words("가나 ")
        assert words == ["가나 "]

    def test_empty(self):
        assert tokenize_words("") == []


# ===== greedy_wrap =====

class TestGreedyWrap:
    def test_fits_one_line(self):
        words = tokenize_words("가나 다라 마바")
        lines = greedy_wrap(words, 17)
        assert len(lines) == 1
        assert measure(lines[0]) <= 17

    def test_wraps_at_boundary(self):
        # 18타일 → 2줄
        text = "가나다라마바사아 자차카타파하한글뿌요"
        words = tokenize_words(text)
        lines = greedy_wrap(words, 17)
        assert len(lines) == 2
        for line in lines:
            assert measure(line) <= 17

    def test_no_leading_space_after_wrap(self):
        """줄바꿈 후 줄 시작에 공백이 오면 안 됨."""
        text = "가나다라마바사아자차 카타파하한글뿌요던전"
        words = tokenize_words(text)
        lines = greedy_wrap(words, 17)
        for i, line in enumerate(lines):
            assert not line.startswith(' '), f"줄{i} '{line}'이 공백 시작"

    def test_no_trailing_space(self):
        """줄 끝에 공백이 남으면 안 됨."""
        words = tokenize_words("가나 다라 마바 사아 자차 카타 파하 한글 뿌요")
        lines = greedy_wrap(words, 10)
        for i, line in enumerate(lines):
            assert not line.endswith(' '), f"줄{i} '{line}'이 공백 끝"

    def test_single_long_word(self):
        """17타일 초과 어절은 분리 불가 — 그대로 한 줄."""
        words = tokenize_words("가나다라마바사아자차카타파하한글뿌요던전")
        lines = greedy_wrap(words, 17)
        # 분리 불가 → 1줄에 그대로
        assert len(lines) == 1


# ===== rewrap_ko =====

class TestRewrapKo:
    def test_no_overflow_returns_none(self):
        ko = "키키모라\n「짧은 대사{ctrl:FF05:0770}{ctrl:FF00}"
        assert rewrap_ko(ko) is None

    def test_basic_rewrap(self):
        ko = "키키모라\n「이것은 열여덟 글자 넘는 아주 긴 대사입니다{ctrl:FF05:0770}{ctrl:FF00}"
        result = rewrap_ko(ko)
        if result is not None:
            body, _ = split_body_tail(result)
            for line in body.split('\n'):
                assert measure(line) <= MAX_WIDTH, f"줄 '{line}' = {measure(line)}타일"

    def test_fixed_break_preserved(self):
        """「 앞의 \\n은 절대 제거되지 않음."""
        ko = "키키모라\n「긴 대사가 여기에 있는데 좀 넘칩니다만\n 두번째 줄도 있어요아르르\n「응 나도{ctrl:FF05:0770}{ctrl:FF00}"
        result = rewrap_ko(ko) or ko
        lines = result.split('{ctrl:FF05}')[0].split('\n')
        # 「로 시작하는 줄 찾기
        bracket_lines = [i for i, l in enumerate(lines)
                        if re.sub(r'\{ctrl:[^}]+\}', '', l).lstrip().startswith('「')]
        # 모든 「줄 앞에 \\n이 있어야 함 (0번 줄 제외)
        for bi in bracket_lines:
            assert bi > 0, "「줄이 첫 줄에 올 수 없음 (이름 줄 필요)"

    def test_no_new_leading_spaces(self):
        """재줄바꿈 후 원래 공백 없던 줄 시작에 공백이 생기면 안 됨."""
        ko = "화자\n「가나다라 마바사아 자차카타 파하한글 뿌요던전입니다{ctrl:FF05:0770}{ctrl:FF00}"
        result = rewrap_ko(ko)
        if result is not None:
            body, _ = split_body_tail(result)
            lines = body.split('\n')
            for i, line in enumerate(lines):
                display = re.sub(r'\{ctrl:[^}]+\}', '', line)
                if display and display[0] == ' ':
                    # 원본에서도 공백이었는지 확인
                    orig_lines = ko.split('{ctrl:FF05}')[0].split('\n')
                    if i < len(orig_lines):
                        orig_disp = re.sub(r'\{ctrl:[^}]+\}', '', orig_lines[i])
                        if not orig_disp or orig_disp[0] != ' ':
                            pytest.fail(f"줄{i}에 새 선행 공백: '{display[:20]}'")

    def test_ctrl_codes_preserved(self):
        """제어코드가 누락되거나 변경되지 않음."""
        ko = "{ctrl:FF0F:3F2C}{ctrl:FF06:0020:00B0}화자\n「가나다라 마바사아 자차카타 파하한글 뿌요던전{ctrl:FF05:0770}{ctrl:FF00}"
        result = rewrap_ko(ko) or ko
        # FF0F, FF06, FF05, FF00 모두 존재
        for code in ['FF0F', 'FF06', 'FF05', 'FF00']:
            assert f'ctrl:{code}' in result, f"{code} 제어코드 누락"

    def test_tail_preserved(self):
        """FF05 이후 꼬리 텍스트가 그대로 보존."""
        tail = "{ctrl:FF05:0770}{ctrl:FF1A}{ctrl:FF00}"
        ko = f"화자\n「매우 긴 대사가 여기에 있어서 넘칩니다 열심히{tail}"
        result = rewrap_ko(ko) or ko
        assert result.endswith(tail), f"꼬리 변경됨: {result[-50:]}"

    def test_page_3line_limit(self):
        """재줄바꿈 결과가 페이지 3줄을 넘으면 적용하지 않음."""
        # 이미 3줄 페이지에서 줄 추가 시도
        ko = "이름\n「첫째줄\n 둘째줄\n 셋째줄이 엄청나게 길어서 넘치는 아주 긴 대사{ctrl:FF05:0770}{ctrl:FF00}"
        result = rewrap_ko(ko)
        if result is not None:
            pages = get_page_line_counts(result)
            for p in pages:
                assert p <= 3, f"페이지 {p}줄 > 3"

    def test_tile_0080_counted(self):
        """{tile:0080}이 타일 수에 포함됨."""
        ko = "이름\n「가{tile:0080}나{tile:0080}다{tile:0080}라{tile:0080}마{tile:0080}바{tile:0080}사{tile:0080}아{tile:0080}자{tile:0080}차{tile:0080}카{tile:0080}타{tile:0080}파{tile:0080}하{tile:0080}한{tile:0080}글{tile:0080}뿌요{ctrl:FF05:0770}{ctrl:FF00}"
        result = rewrap_ko(ko)
        if result is not None:
            body, _ = split_body_tail(result)
            for line in body.split('\n'):
                t = measure(line)
                assert t <= MAX_WIDTH, f"줄 '{line[:30]}...' = {t}타일"


# ===== get_page_line_counts =====

class TestPageLineCounts:
    def test_single_page(self):
        ko = "이름\n「대사{ctrl:FF05:0770}{ctrl:FF00}"
        assert get_page_line_counts(ko) == [2]

    def test_multi_page(self):
        ko = "이름\n「대사1{ctrl:FF05:0770}이름\n「대사2{ctrl:FF05:0770}{ctrl:FF00}"
        pages = get_page_line_counts(ko)
        assert pages == [2, 2]

    def test_three_line_page(self):
        ko = "이름\n「첫째줄\n 둘째줄{ctrl:FF05:0770}{ctrl:FF00}"
        assert get_page_line_counts(ko) == [3]


if __name__ == '__main__':
    pytest.main([__file__, '-v'])

#!/usr/bin/env python3
"""
SEQ 파일에서 기존 번역 JSON으로 커버되지 않는 텍스트 엔트리를 추출.

Zone C (tile code 0x0300-0x0FFF) 타일코드를 포함하는 FF00-종료 텍스트 블록 중,
기존 번역 JSON에 없는 것들을 찾아서 JSON으로 출력.

Approach: Strict contiguous tile-code scanning with false positive filtering.
"""

import json
import os
import struct
import sys
from collections import OrderedDict
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parent.parent
CHARMAP_PATH = PROJECT_ROOT / "assets" / "font16b_charmap.json"
TRANSLATIONS_SEQ_DIR = PROJECT_ROOT / "assets" / "translations" / "seq"
GUIDE_PATH = PROJECT_ROOT / "assets" / "translation_guide" / "jp_ko_guide.json"
DEC_DIR = PROJECT_ROOT / "out" / "dec"
RAW_DIR = PROJECT_ROOT / "out" / "raw_seq"
OUTPUT_PATH = PROJECT_ROOT / "assets" / "translations" / "seq" / "raw" / "uncovered_seq_entries.json"

# Control code parameter counts (from mes.rs)
CONTROL_CODE_PARAMS = {
    0xFF00: 0,
    0xFF02: 0,
    0xFF05: 1,
    0xFF06: 2,
    0xFF0A: 0,
    0xFF0F: 1,
    0xFF19: 5,
    0xFF1A: 0,
    0xFF1B: 2,
    0xFF20: 4,
}


def load_charmap():
    """Load charmap and build tile_code -> character forward map + zone info."""
    with open(CHARMAP_PATH) as f:
        charmap = json.load(f)

    forward = {}
    zone_info = {}  # tile_code -> 'a', 'b', or 'c'

    zone_a = charmap["zone_a"]
    for i, ch in enumerate(zone_a["chars"]):
        if ch is not None:
            tile = zone_a["tile_offset"] + i
            forward[tile] = ch
            zone_info[tile] = 'a'

    zone_b = charmap["zone_b"]
    for i, ch in enumerate(zone_b["chars"]):
        if ch is not None:
            block = i // 64
            local = i % 64
            tile = zone_b["tile_offset"] + block * 128 + local
            forward[tile] = ch
            zone_info[tile] = 'b'

    zone_c = charmap["zone_c"]
    for i, ch in enumerate(zone_c["chars"]):
        if ch is not None:
            block = i // 32
            local = i % 32
            tile = zone_c["tile_offset"] + block * 128 + local * 2
            forward[tile] = ch
            zone_info[tile] = 'c'

    return forward, zone_info


def is_valid_text_word(w, forward_map):
    """Check if a 16-bit word is valid within a text entry."""
    if w in forward_map:
        return True
    if w == 0x0080 or w == 0x0081:
        return True
    return False


def is_zone_c_tile(w):
    return 0x0300 <= w <= 0x0FFF


def is_control_code(w):
    return (w & 0xFF00) == 0xFF00


def control_param_count(code):
    return CONTROL_CODE_PARAMS.get(code, 0)


def format_control(code, params):
    if not params:
        return f"{{ctrl:{code:04X}}}"
    else:
        param_str = ":".join(f"{p:04X}" for p in params)
        return f"{{ctrl:{code:04X}:{param_str}}}"


def bytes_to_hex(data):
    return " ".join(f"{b:02X}" for b in data)


def decode_tiles(raw_bytes, forward_map):
    """Decode raw bytes into text string."""
    parts = []
    pos = 0
    while pos + 1 < len(raw_bytes):
        w = struct.unpack(">H", raw_bytes[pos:pos + 2])[0]
        if w == 0xFF00:
            parts.append("{ctrl:FF00}")
            pos += 2
        elif is_control_code(w):
            param_count = control_param_count(w)
            params = []
            for i in range(param_count):
                poff = pos + 2 + i * 2
                if poff + 1 < len(raw_bytes):
                    params.append(struct.unpack(">H", raw_bytes[poff:poff + 2])[0])
            if w == 0xFF02:
                parts.append("\n")
            else:
                parts.append(format_control(w, params))
            pos += 2 + param_count * 2
        elif w in forward_map:
            parts.append(forward_map[w])
            pos += 2
        elif w == 0x0080 or w == 0x0081:
            parts.append("{tile:0080}")
            pos += 2
        else:
            parts.append(f"{{tile:{w:04X}}}")
            pos += 2
    return "".join(parts)


def is_plausible_japanese_text(decoded_text, tile_count, forward_map, zone_info, raw_bytes):
    """
    Heuristic check: is this decoded text plausible Japanese?

    False positives tend to be:
    - Single random kanji (1 tile)
    - Mixed ASCII + random Zone C (like "lョC", "6配")
    - Pure punctuation/symbols with 1 Zone C tile

    Real entries tend to be:
    - Multiple kana tiles in sequence (hiragana/katakana runs)
    - Known patterns (verb forms, questions)
    - Have Zone B kana (0x0500-0x07FF in Zone C charmap which maps to kana)
    """
    # Strip control codes
    clean = decoded_text
    for prefix in ["{ctrl:", "{tile:"]:
        while prefix in clean:
            s = clean.index(prefix)
            e = clean.index("}", s) + 1
            clean = clean[:s] + clean[e:]
    clean = clean.replace("\n", "").strip()

    if not clean:
        return False

    # Count character types in the raw tiles
    kana_count = 0  # Zone C kana (hiragana/katakana in the 0x0500-0x07FF range)
    kanji_count = 0  # Zone C kanji (0x0800+)
    ascii_count = 0  # Zone C ASCII/numbers
    symbol_count = 0  # Zone C symbols/punctuation
    zone_b_kana = 0  # Zone B tiles that are kana

    pos = 0
    while pos + 1 < len(raw_bytes):
        w = struct.unpack(">H", raw_bytes[pos:pos + 2])[0]
        if w == 0xFF00 or is_control_code(w):
            break
        if w == 0x0080 or w == 0x0081:
            pos += 2
            continue
        if w in forward_map:
            ch = forward_map[w]
            zone = zone_info.get(w, '?')

            if zone == 'a':
                # Zone A: 8x8 ASCII, numbers, symbols
                if ch.isascii() and (ch.isalpha() or ch.isdigit()):
                    ascii_count += 1
                else:
                    symbol_count += 1
            elif zone == 'b':
                if any(0x3040 <= ord(c) <= 0x30FF for c in ch):
                    zone_b_kana += 1
                elif ch.isascii() and (ch.isalpha() or ch.isdigit()):
                    ascii_count += 1
            elif zone == 'c':
                # Classify Zone C characters
                if any(0x3040 <= ord(c) <= 0x309F for c in ch):  # Hiragana
                    kana_count += 1
                elif any(0x30A0 <= ord(c) <= 0x30FF for c in ch):  # Katakana
                    kana_count += 1
                elif any(0x4E00 <= ord(c) <= 0x9FFF for c in ch):  # CJK
                    kanji_count += 1
                elif ch.isascii() and (ch.isalpha() or ch.isdigit()):
                    ascii_count += 1
                else:
                    symbol_count += 1
        pos += 2

    text_tiles = kana_count + kanji_count

    # Rule 1: Single tile entries are very likely false positives
    if tile_count <= 1:
        return False

    # Rule 2: If only 2 tiles and no kana, likely false positive (e.g. "6配", "+隠")
    if tile_count <= 2 and kana_count == 0 and zone_b_kana == 0:
        return False

    # Rule 3: 3 tiles with no kana and contains ASCII (like "lョC")
    if tile_count <= 3 and kana_count + zone_b_kana == 0 and ascii_count > 0:
        return False

    # Rule 4: Entries that are only symbols/punctuation
    if text_tiles == 0 and symbol_count > 0 and kana_count == 0 and zone_b_kana == 0:
        return False

    # Rule 5: Very short entries (2 tiles) with a digit/ascii + random kanji
    if tile_count <= 2 and ascii_count >= 1 and kanji_count <= 1 and kana_count == 0:
        return False

    # Rule 6: Short entries mixing ASCII numbers with kana fragments
    if tile_count <= 3 and ascii_count >= 1 and kana_count <= 1 and kanji_count == 0:
        return False

    # Rule 7: Pure punctuation/symbols (e.g. "---")
    if kana_count == 0 and kanji_count == 0 and symbol_count > 0:
        return False

    # Rule 8: Single kanji followed by only ASCII (e.g. "願Config")
    if kanji_count == 1 and ascii_count >= 2 and kana_count == 0:
        return False

    # Rule 9: Digit-starting entries with only 1 kana (e.g. "2ぺ", "26ょ", "26代")
    if ascii_count >= 1 and (kana_count + kanji_count) <= 1 and tile_count <= 4:
        return False

    return True


def scan_seq_strict(data, forward_map, zone_info):
    """Strictly scan for contiguous text entries terminated by FF00."""
    entries = []
    data_len = len(data)
    pos = 0

    while pos + 1 < data_len:
        w = struct.unpack(">H", data[pos:pos + 2])[0]

        if is_valid_text_word(w, forward_map):
            start = pos
            p = pos
            has_zone_c = False
            tile_count = 0
            found_ff00 = False

            while p + 1 < data_len:
                w2 = struct.unpack(">H", data[p:p + 2])[0]

                if w2 == 0xFF00:
                    found_ff00 = True
                    p += 2
                    break
                elif is_valid_text_word(w2, forward_map):
                    tile_count += 1
                    if is_zone_c_tile(w2):
                        has_zone_c = True
                    p += 2
                elif is_control_code(w2):
                    param_count = control_param_count(w2)
                    p += 2 + param_count * 2
                else:
                    break

            if found_ff00 and tile_count >= 1:
                raw = data[start:p]
                text = decode_tiles(raw, forward_map)
                entries.append((start, raw, text, has_zone_c, tile_count))
                pos = p
            else:
                pos += 2
        else:
            pos += 2

    return entries


def load_existing_translations():
    """Load all existing (source, offset_str) pairs."""
    covered = set()
    for subdir in ["needs_review", "needs_human_review", "complete", "in_progress"]:
        dirpath = TRANSLATIONS_SEQ_DIR / subdir
        if not dirpath.is_dir():
            continue
        for fname in sorted(os.listdir(dirpath)):
            if not fname.endswith(".json"):
                continue
            try:
                with open(dirpath / fname) as f:
                    data = json.load(f)
            except Exception:
                continue
            source = data.get("source", "")
            for entry in data.get("entries", []):
                offset = entry.get("offset", "")
                # Normalize: store as integer for comparison
                try:
                    off_int = int(offset, 16)
                    covered.add((source, off_int))
                except ValueError:
                    pass
    return covered


def load_guide():
    """Load JP->KO translation guide."""
    if not GUIDE_PATH.exists():
        return {}
    with open(GUIDE_PATH) as f:
        guide = json.load(f)
    jp_ko = {}
    for category, mappings in guide.items():
        if isinstance(mappings, dict):
            jp_ko.update(mappings)
    return jp_ko


def suggest_translation(decoded_text, jp_ko_guide):
    """Try to suggest Korean translation for simple/known entries."""
    # Strip control codes and tiles for matching
    clean = decoded_text
    for tag in ["{ctrl:", "{tile:"]:
        while tag in clean:
            s = clean.index(tag)
            e = clean.index("}", s) + 1
            clean = clean[:s] + clean[e:]
    clean = clean.replace("\n", "").strip()

    # Direct match
    if clean in jp_ko_guide:
        return jp_ko_guide[clean]

    # Common patterns (ko field includes {ctrl:FF00} to match existing format)
    common = {
        "入る": "들어간다{ctrl:FF00}",
        "入らない": "안들어가{ctrl:FF00}",
        "進む": "나아간다{ctrl:FF00}",
        "もどる": "돌아감{ctrl:FF00}",
        "はい": "예{ctrl:FF00}",
        "いいえ": "아니오{ctrl:FF00}",
        "だった!": "였다!{ctrl:FF00}",
    }
    if clean in common:
        return common[clean]

    # Check if original text starts with {tile:0080} (leading space in menu items)
    if decoded_text.startswith("{tile:0080}"):
        menu_items = {
            "道具": "{tile:0080}도구{ctrl:FF00}",
            "地面": "{tile:0080}지면{ctrl:FF00}",
            "特技": "{tile:0080}특기{ctrl:FF00}",
            "設定": "{tile:0080}설정{ctrl:FF00}",
        }
        if clean in menu_items:
            return menu_items[clean]

    # Clean with space preserved (for space-separated patterns)
    clean_sp = decoded_text
    for tag in ["{ctrl:", "{tile:"]:
        while tag in clean_sp:
            s = clean_sp.index(tag)
            e = clean_sp.index("}", s) + 1
            clean_sp = clean_sp[:s] + " " + clean_sp[e:]
    clean_sp = clean_sp.replace("\n", " ").strip()
    # Collapse multiple spaces
    while "  " in clean_sp:
        clean_sp = clean_sp.replace("  ", " ")

    tile_sp = "{tile:0080}"

    # Patterns with space (tile:0080)
    # "XX って?" -> "XX 라고?"
    if "って?" in clean_sp:
        name_part = clean_sp.replace("って?", "").strip()
        if name_part in jp_ko_guide:
            return f"{jp_ko_guide[name_part]}{tile_sp}라고?{{ctrl:FF00}}"

    # Common space-separated patterns (ko includes {tile:0080} for space, {ctrl:FF00} at end)
    space_common = {
        "うん そうだよ": f"응{tile_sp}그래{{ctrl:FF00}}",
        "うん 実は…": f"응{tile_sp}사실은…{{ctrl:FF00}}",
        "ま まさかぁ…": f"설{tile_sp}설마…{{ctrl:FF00}}",
        "そうよ 悪い?": f"그래{tile_sp}나빠?{{ctrl:FF00}}",
        "実は まだ入れないんだ": f"사실{tile_sp}아직 못 들어가{{ctrl:FF00}}",
        "うん 行こう!": f"응{tile_sp}가자!{{ctrl:FF00}}",
        "うん 外に出よう!": f"응{tile_sp}밖으로 나가자!{{ctrl:FF00}}",
        "ううん 出ないよ!": f"아니{tile_sp}안 나가!{{ctrl:FF00}}",
        " 道具": f"{{tile:0080}}도구{{ctrl:FF00}}",
        " 地面": f"{{tile:0080}}지면{{ctrl:FF00}}",
        " 特技": f"{{tile:0080}}특기{{ctrl:FF00}}",
        " 設定": f"{{tile:0080}}설정{{ctrl:FF00}}",
        "に いのった": f"에{tile_sp}기도했다{{ctrl:FF00}}",
        "セリリちゃん どこ": f"세리리{tile_sp}어디{{ctrl:FF00}}",
        "うろこさかなびと って?": f"비늘물고기인간{tile_sp}라고?{{ctrl:FF00}}",
        "戦闘 指 .中": f"전투{tile_sp}지{tile_sp}.중{tile_sp}{{ctrl:FF00}}",
    }
    if clean_sp in space_common:
        return space_common[clean_sp]

    return ""


def get_all_seq_files():
    """Get all SEQ files (decompressed CNX + RAW)."""
    seq_files = {}
    if DEC_DIR.is_dir():
        for f in sorted(DEC_DIR.iterdir()):
            if f.suffix.upper() == ".SEQ":
                seq_files[f.name] = f
    if RAW_DIR.is_dir():
        for f in sorted(RAW_DIR.iterdir()):
            if f.suffix.upper() == ".SEQ":
                if f.name not in seq_files:
                    seq_files[f.name] = f
    return sorted(seq_files.items())


def main():
    print("Loading charmap...", file=sys.stderr)
    forward_map, zone_info = load_charmap()
    print(f"  {len(forward_map)} tile codes", file=sys.stderr)

    print("Loading existing translations...", file=sys.stderr)
    covered = load_existing_translations()
    print(f"  {len(covered)} covered entries", file=sys.stderr)

    print("Loading translation guide...", file=sys.stderr)
    jp_ko_guide = load_guide()
    print(f"  {len(jp_ko_guide)} JP->KO pairs", file=sys.stderr)

    print("Getting SEQ files...", file=sys.stderr)
    seq_files = get_all_seq_files()
    print(f"  {len(seq_files)} SEQ files", file=sys.stderr)

    all_uncovered = []
    stats = {
        "scanned": 0,
        "total_entries": 0,
        "covered_skip": 0,
        "no_zone_c_skip": 0,
        "false_positive_skip": 0,
        "uncovered": 0,
    }

    for seq_name, seq_path in seq_files:
        data = seq_path.read_bytes()
        if len(data) < 4:
            continue

        stats["scanned"] += 1
        entries = scan_seq_strict(data, forward_map, zone_info)
        stats["total_entries"] += len(entries)

        for offset, raw_bytes, decoded_text, has_zone_c, tile_count in entries:
            offset_int = offset

            # Skip already covered
            if (seq_name, offset_int) in covered:
                stats["covered_skip"] += 1
                continue

            # Skip no Zone C
            if not has_zone_c:
                stats["no_zone_c_skip"] += 1
                continue

            # Strip control codes for emptiness check
            stripped = decoded_text
            for tag in ["{ctrl:", "{tile:"]:
                while tag in stripped:
                    s = stripped.index(tag)
                    e = stripped.index("}", s) + 1
                    stripped = stripped[:s] + stripped[e:]
            stripped = stripped.replace("\n", "").strip()
            if not stripped:
                continue

            # Apply false positive heuristics
            if not is_plausible_japanese_text(
                decoded_text, tile_count, forward_map, zone_info, raw_bytes
            ):
                stats["false_positive_skip"] += 1
                continue

            # Format offset consistently (6 hex digits)
            offset_str = f"0x{offset:06X}"

            ko_suggestion = suggest_translation(decoded_text, jp_ko_guide)

            entry = OrderedDict([
                ("source", seq_name),
                ("offset", offset_str),
                ("raw_hex", bytes_to_hex(raw_bytes)),
                ("text", decoded_text),
                ("ko", ko_suggestion),
                ("status", "needs_review"),
            ])
            all_uncovered.append(entry)
            stats["uncovered"] += 1

    # Sort by source then offset
    all_uncovered.sort(key=lambda e: (e["source"], int(e["offset"], 16)))

    # Summary
    print(f"\n--- Summary ---", file=sys.stderr)
    print(f"  SEQ files scanned: {stats['scanned']}", file=sys.stderr)
    print(f"  Total text entries: {stats['total_entries']}", file=sys.stderr)
    print(f"  Already covered: {stats['covered_skip']}", file=sys.stderr)
    print(f"  No Zone C: {stats['no_zone_c_skip']}", file=sys.stderr)
    print(f"  False positives filtered: {stats['false_positive_skip']}", file=sys.stderr)
    print(f"  UNCOVERED ENTRIES: {stats['uncovered']}", file=sys.stderr)

    by_source = {}
    for e in all_uncovered:
        by_source[e["source"]] = by_source.get(e["source"], 0) + 1
    print(f"\n  By source ({len(by_source)} files):", file=sys.stderr)
    for src in sorted(by_source.keys()):
        print(f"    {src}: {by_source[src]}", file=sys.stderr)

    # Write
    OUTPUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    result = OrderedDict([
        ("_meta", OrderedDict([
            ("description", "SEQ 파일 내 기존 번역으로 커버되지 않는 텍스트 엔트리"),
            ("total", len(all_uncovered)),
            ("generated_by", "scripts/extract_uncovered_seq.py"),
        ])),
        ("entries", all_uncovered),
    ])

    with open(OUTPUT_PATH, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)

    print(f"\nOutput: {OUTPUT_PATH}", file=sys.stderr)


if __name__ == "__main__":
    main()

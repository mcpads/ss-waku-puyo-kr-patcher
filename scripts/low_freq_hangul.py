#!/usr/bin/env python3
"""
Analyze low-frequency Hangul syllables (U+AC00-U+D7A3) across all translation JSON files.
Groups results by frequency (1-5) and shows full context for every occurrence.
"""

import json
import os
import re
import sys
from collections import defaultdict
from pathlib import Path

TRANSLATIONS_DIR = Path(__file__).parent.parent / "assets" / "translations"
MARKUP_PATTERN = re.compile(r'\{(?:ctrl|tile):[^}]*\}')

def is_hangul_syllable(ch):
    return 0xAC00 <= ord(ch) <= 0xD7A3

def strip_markup(text):
    """Remove {ctrl:...} and {tile:...} patterns for character counting."""
    return MARKUP_PATTERN.sub('', text)

def classify_route(filename):
    """Classify route by filename patterns."""
    name = filename.upper()
    if '_GA' in name or '_0A' in name or 'END_A' in name:
        return 'A'
    if '_GR' in name or '_0R' in name or 'END_R' in name:
        return 'R'
    if '_GS' in name or '_0S' in name or 'END_S' in name:
        return 'S'
    return 'Common'

def process_files():
    # char -> total count
    char_freq = defaultdict(int)
    # char -> list of (filename, entry_id, ko_text, jp_text, route)
    char_occurrences = defaultdict(list)
    # char -> set of routes
    char_routes = defaultdict(set)

    files_scanned = 0
    entries_scanned = 0

    for root, dirs, files in os.walk(TRANSLATIONS_DIR):
        for fname in sorted(files):
            if not fname.endswith('.json'):
                continue
            fpath = os.path.join(root, fname)
            rel_path = os.path.relpath(fpath, TRANSLATIONS_DIR)

            try:
                with open(fpath, 'r', encoding='utf-8') as f:
                    data = json.load(f)
            except (json.JSONDecodeError, UnicodeDecodeError) as e:
                print(f"WARN: skip {rel_path}: {e}", file=sys.stderr)
                continue

            files_scanned += 1
            route = classify_route(fname)

            entries = []
            if isinstance(data, dict) and 'entries' in data:
                entries = data['entries']
            elif isinstance(data, list):
                entries = data

            for entry in entries:
                if not isinstance(entry, dict):
                    continue

                ko = entry.get('ko', '')
                if not ko or not isinstance(ko, str):
                    continue

                # Get JP text - could be 'text' or 'jp'
                jp = entry.get('text', '') or entry.get('jp', '') or ''
                entry_id = entry.get('id', '') or ', '.join(entry.get('ids', [])) or '?'

                entries_scanned += 1

                # Strip markup for counting
                clean_ko = strip_markup(ko)

                # Count each hangul in this entry
                seen_in_entry = set()
                for ch in clean_ko:
                    if is_hangul_syllable(ch):
                        char_freq[ch] += 1
                        if ch not in seen_in_entry:
                            seen_in_entry.add(ch)
                            char_occurrences[ch].append((rel_path, entry_id, ko, jp, route))
                            char_routes[ch].add(route)

                # Also count duplicates within the same entry
                # (char_freq already counts all occurrences)
                # But char_occurrences should list once per entry
                # Actually, re-check: we want total frequency = total count across ALL text
                # And occurrence list = each entry where it appears (listed once per entry)
                # The frequency already counts duplicates within an entry via char_freq[ch] += 1

    return char_freq, char_occurrences, char_routes, files_scanned, entries_scanned

def main():
    print("=" * 80)
    print("Low-frequency Hangul analysis (freq <= 5)")
    print("=" * 80)
    print()

    char_freq, char_occurrences, char_routes, files_scanned, entries_scanned = process_files()

    # Filter to freq <= 5
    low_freq = {ch: freq for ch, freq in char_freq.items() if freq <= 5}

    # Stats
    total_unique = len(char_freq)
    total_low = len(low_freq)
    print(f"Files scanned:           {files_scanned}")
    print(f"Entries scanned:         {entries_scanned}")
    print(f"Unique Hangul syllables: {total_unique}")
    print(f"Syllables with freq<=5:  {total_low}")
    print()

    # Group by frequency
    for target_freq in range(1, 6):
        chars_at_freq = sorted([ch for ch, f in low_freq.items() if f == target_freq])
        if not chars_at_freq:
            continue

        print("=" * 80)
        print(f"=== freq={target_freq} ({len(chars_at_freq)} characters) ===")
        print("=" * 80)
        print()

        for ch in chars_at_freq:
            routes = char_routes[ch]
            route_str = '+'.join(sorted(routes))
            print(f"[{ch}] U+{ord(ch):04X} (freq {char_freq[ch]}, route: {route_str})")

            for rel_path, entry_id, ko, jp, route in char_occurrences[ch]:
                # Show filename without the long path prefix
                short_file = os.path.basename(rel_path).replace('.json', '')
                print(f"  [{short_file}] {entry_id}:")
                print(f"    JP: {jp}")
                print(f"    KO: {ko}")
            print()

    # Summary table: freq distribution
    print("=" * 80)
    print("Summary: freq distribution of low-freq characters")
    print("=" * 80)
    for f in range(1, 6):
        chars = sorted([ch for ch, freq in low_freq.items() if freq == f])
        if chars:
            print(f"  freq={f}: {len(chars)} chars: {''.join(chars)}")
    print()
    print(f"Total low-freq chars (<=5): {total_low}")
    print(f"Total unique Hangul chars:  {total_unique}")

if __name__ == '__main__':
    main()

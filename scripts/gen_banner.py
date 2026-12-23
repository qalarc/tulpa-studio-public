#!/usr/bin/env python3
"""gen_banner.py — TULPA STUDIO half-block ASCII banner generator.

Design system: StyleBench/media-studio phosphor banner — box border with the
`.sub` version line embedded in the bottom rule, 2 art rows spelling the app
name in half-block glyphs (█ ▀ ▄).

Method: each letter is a 4-pixel-tall bitmap; each pair of pixel rows is
encoded into ONE text row (both=█, top=▀, bottom=▄, none=space). Art is
pasted into ui/index.html's <pre class="banner"> — this script is the source
of truth for the art (house rule: preserve creation code).

Run: python3 scripts/gen_banner.py
"""

import sys

# 4-row pixel bitmaps per letter (strings of 0/1). House style = squared.
LETTERS = {
    "T": ["111", "111", "010", "010"],  # 2px top bar — matches original banner chunk
    "U": ["101", "101", "101", "111"],
    "L": ["100", "100", "100", "111"],
    "P": ["110", "101", "110", "100"],
    "A": ["111", "101", "111", "101"],
    "S": ["111", "100", "111", "001"],
    "D": ["110", "101", "101", "110"],
    "I": ["1", "1", "1", "1"],
    "O": ["111", "101", "101", "111"],
}

TEXT = "TULPA STUDIO"
SUB = "TULPA STUDIO · CHARACTER STUDIO · v0.3.0"


def encode_pair(top: str, bot: str) -> str:
    """Encode two pixel rows into one half-block text row."""
    out = []
    for a, b in zip(top, bot):
        out.append(
            "█"
            if a == "1" and b == "1"
            else "▀"
            if a == "1"
            else "▄"
            if b == "1"
            else " "
        )
    return "".join(out)


def render(word: str) -> list[str]:
    """Return the 2 art rows for `word` (1px letter gaps, 3px word gap)."""
    rows = ["", ""]
    for i, ch in enumerate(word):
        if ch == " ":
            rows[0] += "   "
            rows[1] += "   "
            continue
        px = LETTERS[ch]
        rows[0] += encode_pair(px[0], px[1])
        rows[1] += encode_pair(px[2], px[3])
        if i + 1 < len(word) and word[i + 1] != " ":
            rows[0] += " "
            rows[1] += " "
    return rows


def banner() -> str:
    art = render(TEXT)
    art_w = max(len(r) for r in art)
    # inner width: art + 2 leading + 2 trailing pad, widened for the sub line
    inner = max(art_w + 4, len(SUB) + 12)
    top = "┌" + "─" * inner + "┐"
    mid = []
    for r in art:
        mid.append("│  " + r.ljust(inner - 2) + "│")
    # bottom rule with the .sub span embedded (HTML) — counts as plain text here
    lo, hi = "└", "┘"
    pad_l = 4
    # total = 1(lo) + pad_l + SUB + dashes + 1(hi)  ==  inner + 2
    dashes = inner - pad_l - len(SUB)
    assert dashes >= 2, "sub line too long for banner width"
    bot = lo + "─" * pad_l + SUB + "─" * dashes + hi
    return "\n".join([top] + mid + [bot])


if __name__ == "__main__":
    b = banner()
    print(b)
    widths = {len(line) for line in b.splitlines()}
    print(
        f"\n[gen_banner] line widths: {sorted(widths)}  max={max(widths)} (target <= 80)",
        file=sys.stderr,
    )
    assert len(widths) == 1, "ragged banner — padding bug"

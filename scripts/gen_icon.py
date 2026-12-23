#!/usr/bin/env python3
"""gen_icon.py — Tulpa Studio window/taskbar icon.

Phosphor-amber "tulpa sigil": a minimal concentric-eye glyph — #ffb000
1px-feel line art on #0b0d09, sharp corners. Elements:
  - outer square border (the frame)
  - inner eye: two opposing arcs forming a lens + circle pupil + centre dot
  - three radiating dashes above (the "gaze rays")

Output: 1024x1024 PNG at <repo>/icon.png
(then `cargo tauri icon icon.png` derives src-tauri/icons/*).

House rule: this generator IS the source of truth for the icon — keep it
beside the output. Run: python3 scripts/gen_icon.py
"""

import os
from PIL import Image, ImageDraw

SIZE = 1024
AMBER = (255, 176, 0, 255)  # #ffb000 phosphor amber
BG = (11, 13, 9, 255)  # #0b0d09 studio background

img = Image.new("RGBA", (SIZE, SIZE), BG)
d = ImageDraw.Draw(img)

# Stroke widths: ~14px reads as fine 1px line art at 128px, stays visible at 32px
W_THIN = 14
W_MAIN = 16

# ---- outer square border (sharp corners, inset from canvas edge) ----
inset = 118
d.rectangle([inset, inset, SIZE - inset, SIZE - inset], outline=AMBER, width=W_THIN)

# ---- the eye: two opposing arcs meeting at sharp left/right corners ----
# upper lid: circle centred BELOW centre; lower lid: centred ABOVE.
# The two circles (same R, centres offset ±`off` vertically) intersect at
# angle asin(off/R) from horizontal ≈ 26.6° — arcs must reach those points to
# form a closed lens. spread is set 2° PAST the intersection so the stroke
# ends overlap into solid sharp corners.
cx, cy = SIZE // 2, SIZE // 2 + 16
R = 330
off = 148  # vertical offset of the two arc centres
import math

spread = math.degrees(math.asin(off / R)) - 2  # ≈ 24.6°

# upper arc — from just-left-of-12 o'clock sweep to the top half
upper_box = [cx - R, (cy + off) - R, cx + R, (cy + off) + R]
d.arc(upper_box, start=180 + spread, end=360 - spread, fill=AMBER, width=W_MAIN)
# lower arc
lower_box = [cx - R, (cy - off) - R, cx + R, (cy - off) + R]
d.arc(lower_box, start=spread, end=180 - spread, fill=AMBER, width=W_MAIN)

# ---- pupil: concentric circles, sharp ----
pupil_r = 86
d.ellipse(
    [cx - pupil_r, cy - pupil_r, cx + pupil_r, cy + pupil_r],
    outline=AMBER,
    width=W_MAIN,
)
dot_r = 26
d.ellipse([cx - dot_r, cy - dot_r, cx + dot_r, cy + dot_r], fill=AMBER)

# ---- three radiating dashes above the eye ----
dash = 78
for x0, y0, x1, y1 in [
    (cx, inset + 78, cx, inset + 78 + dash),  # centre, vertical
    (cx - 168, inset + 108, cx - 118, inset + 158 + dash),  # left, angled in
    (cx + 168, inset + 108, cx + 118, inset + 158 + dash),  # right, angled in
]:
    d.line([x0, y0, x1, y1], fill=AMBER, width=W_MAIN)

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "icon.png")
img.save(OUT)
print(f"saved {OUT} ({SIZE}x{SIZE})")

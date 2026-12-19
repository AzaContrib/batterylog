#!/usr/bin/env python3
"""Generate assets/battery.ico plus tray level variants with PIL.

Re-run after editing: python3 tools/make_icon.py
The .ico files are committed; this script just regenerates them.
"""
import os
from PIL import Image, ImageDraw

ASSETS = os.path.join(os.path.dirname(__file__), "..", "assets")
os.makedirs(ASSETS, exist_ok=True)

OUTLINE = (28, 39, 51, 255)      # dark slate
FILL_BG = (238, 242, 246, 255)   # near-white body


def draw(fill_frac, color):
    S = 256
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    # terminal nub
    d.rounded_rectangle([214, 96, 240, 160], radius=8, fill=OUTLINE)
    # body
    d.rounded_rectangle([24, 64, 220, 192], radius=20, fill=FILL_BG,
                        outline=OUTLINE, width=12)
    # charge level, inset with padding
    if fill_frac > 0:
        level_right = 44 + int(fill_frac * (200 - 44))
        d.rounded_rectangle([44, 84, level_right, 172], radius=10, fill=color)
    return img


VARIANTS = {
    "battery.ico": (draw(0.68, (47, 158, 68, 255)), True),   # app/exe icon
    "icon-green.ico": (draw(0.72, (47, 158, 68, 255)), False),
    "icon-amber.ico": (draw(0.25, (232, 137, 12, 255)), False),
    "icon-red.ico": (draw(0.12, (224, 49, 49, 255)), False),
    "icon-grey.ico": (draw(0.0, (150, 160, 170, 255)), False),
}

for name, (img, preview) in VARIANTS.items():
    path = os.path.join(ASSETS, name)
    img.save(path, format="ICO",
             sizes=[(256, 256), (128, 128), (64, 64), (48, 48), (32, 32), (16, 16)])
    print("wrote", os.path.abspath(path), os.path.getsize(path), "bytes")
    if preview:
        img.save("/tmp/battery-icon-preview.png")

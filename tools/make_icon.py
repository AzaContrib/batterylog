#!/usr/bin/env python3
"""Regenerate the desktop and installer icons using Pillow."""
from pathlib import Path
from PIL import Image, ImageDraw

assets = Path(__file__).resolve().parents[1] / 'assets'
image = Image.new('RGBA', (256, 256))
draw = ImageDraw.Draw(image)
outline = (28, 39, 51, 255)
draw.rounded_rectangle([214, 96, 240, 160], radius=8, fill=outline)
draw.rounded_rectangle([24, 64, 220, 192], radius=20, fill=(238, 242, 246, 255),
                       outline=outline, width=12)
draw.rounded_rectangle([44, 84, 150, 172], radius=10, fill=(47, 158, 68, 255))
image.save(assets / 'battery.ico', sizes=[(n, n) for n in (256, 128, 64, 48, 32, 16)])
image.save(assets / 'battery.png')

#!/usr/bin/env python3
"""Renders the admin UI's PNG icons from src/admin/ui/brand/icon.svg with headless Chromium.

    pip install playwright && playwright install chromium   # once
    python3 scripts/render-icons.py

Rounded icons keep transparent corners; the Apple touch icon and the maskable icon are full-bleed
(iOS and Android apply their own mask), with the logo inset on its own gradient.
"""
from pathlib import Path

from playwright.sync_api import sync_playwright

BRAND = Path(__file__).resolve().parent.parent / "src/admin/ui/brand"
SVG = (BRAND / "icon.svg").read_text()
# (file, size, inset fraction, full-bleed background)
ICONS = [
    ("icon-192.png", 192, 0.0, None),
    ("icon-512.png", 512, 0.0, None),
    ("apple-touch-icon.png", 180, 0.0, "linear-gradient(135deg,#3f63e0,#7b4ee6)"),
    ("icon-maskable-512.png", 512, 0.12, "linear-gradient(135deg,#3f63e0,#7b4ee6)"),
]

with sync_playwright() as p:
    browser = p.chromium.launch()  # set executable_path= to use a system Chromium
    for name, size, inset, background in ICONS:
        page = browser.new_page(viewport={"width": size, "height": size})
        inner = round(size * (1 - 2 * inset))
        svg = SVG.replace("<svg ", f'<svg width="{inner}" height="{inner}" ', 1)
        if background:
            # Full bleed: drop the rounded corners so the platform mask shapes it.
            svg = svg.replace('rx="15"', 'rx="0"')
        page.set_content(
            f"<body style='margin:0;width:{size}px;height:{size}px;display:grid;place-items:center;"
            f"background:{background or 'transparent'}'>{svg}</body>"
        )
        page.screenshot(path=str(BRAND / name), omit_background=background is None)
        page.close()
        print("wrote", name)
    browser.close()

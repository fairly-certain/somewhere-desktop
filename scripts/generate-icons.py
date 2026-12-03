#!/usr/bin/env python3
"""Generate macOS (.icns), Windows (.ico), and Linux/Web PNG icon sets from Somewhere SVGs.

Run with:
    uv run --with cairosvg --with pillow python3 scripts/generate-icons.py
"""

from __future__ import annotations

import io
from pathlib import Path

import cairosvg
from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
BRAND_DIR = ROOT / "assets" / "brand"
OUT_DIR = ROOT / "assets" / "icons"
PNG_DIR = OUT_DIR / "png"
MAC_ICON_SVG = BRAND_DIR / "somewhere-icon.svg"
MARK_SVG = BRAND_DIR / "somewhere-mark.svg"

PNG_SIZES = [16, 32, 48, 64, 128, 256, 512, 1024]
ICO_SIZES = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]


def make_fullbleed_svg(mac_svg: str) -> str:
    """Create a full-bleed variant for Linux/Windows small tiles (no macOS 100px squircle margin)."""
    # Replace the macOS 824x824 inset rect & wrap motif with 1.24x scale around center (512, 512).
    # Simply shifting viewBox to "100 100 824 824" cleanly crops the 100px transparent macOS margin
    # while keeping exact proportions, rounded corners, grid alignment, and gradients intact!
    return mac_svg.replace('viewBox="0 0 1024 1024"', 'viewBox="100 100 824 824"')


def render_png_bytes(svg_bytes: bytes, size: int) -> bytes:
    return cairosvg.svg2png(bytestring=svg_bytes, output_width=size, output_height=size)


def render_image(svg_bytes: bytes, size: int) -> Image.Image:
    return Image.open(io.BytesIO(render_png_bytes(svg_bytes, size))).convert("RGBA")


def main() -> None:
    PNG_DIR.mkdir(parents=True, exist_ok=True)

    mac_svg_text = MAC_ICON_SVG.read_text(encoding="utf-8")
    mac_svg_bytes = mac_svg_text.encode("utf-8")

    fullbleed_svg_text = make_fullbleed_svg(mac_svg_text)
    fullbleed_svg_path = BRAND_DIR / "somewhere-icon-fullbleed.svg"
    fullbleed_svg_path.write_text(fullbleed_svg_text, encoding="utf-8")
    fullbleed_svg_bytes = fullbleed_svg_text.encode("utf-8")

    # 1. Full-bleed PNGs for Linux hicolor / desktop / docs / web
    for size in PNG_SIZES:
        out = PNG_DIR / f"icon_{size}.png"
        out.write_bytes(render_png_bytes(fullbleed_svg_bytes, size))

    # 2. macOS squircle-inset PNGs + Somewhere.icns
    mac_1024 = render_image(mac_svg_bytes, 1024)
    mac_png_dir = OUT_DIR / "macos"
    mac_png_dir.mkdir(parents=True, exist_ok=True)
    for size in [16, 32, 64, 128, 256, 512, 1024]:
        (mac_png_dir / f"icon_{size}.png").write_bytes(render_png_bytes(mac_svg_bytes, size))
    icns_path = OUT_DIR / "Somewhere.icns"
    mac_1024.save(
        icns_path,
        format="ICNS",
        append_images=[render_image(mac_svg_bytes, s) for s in (512, 256, 128, 64, 32, 16)],
    )

    # 3. Windows .ico (full-bleed)
    ico_path = OUT_DIR / "somewhere.ico"
    win_256 = render_image(fullbleed_svg_bytes, 256)
    win_256.save(ico_path, format="ICO", sizes=ICO_SIZES)

    # 4. Monochrome mark PNGs (light & dark variants)
    mark_text = MARK_SVG.read_text(encoding="utf-8")
    for name, color in [("dark", "#F4F7FB"), ("light", "#0F172A"), ("accent", "#FF5A36")]:
        colored = mark_text.replace("currentColor", color).encode("utf-8")
        for size in (64, 256):
            (PNG_DIR / f"mark_{name}_{size}.png").write_bytes(render_png_bytes(colored, size))

    print(f"Generated icons in {OUT_DIR}:")
    print(f"  macOS ICNS: {icns_path} ({icns_path.stat().st_size} bytes)")
    print(f"  Windows ICO: {ico_path} ({ico_path.stat().st_size} bytes)")
    print(f"  PNGs: {len(PNG_SIZES)} full-bleed + macOS + mark variants")


if __name__ == "__main__":
    main()

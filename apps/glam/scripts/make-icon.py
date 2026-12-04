#!/usr/bin/env python3
"""Render Glam's SVG to ICNS; optionally regenerate the Rune sidebar pixels.

Build-time tools: librsvg's rsvg-convert and macOS iconutil. ImageMagick is
needed only with --sidebar to export the small straight-alpha RGBA asset.
"""

import argparse
import shutil
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "desktop/assets/glam-icon.svg"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--preview", type=Path, help="Export the full 1024px PNG")
    parser.add_argument("--sidebar", type=Path, help="Regenerate the 128px Rune RGBA asset")
    args = parser.parse_args()
    renderer = shutil.which("rsvg-convert")
    if not renderer:
        parser.error("rsvg-convert is required (brew install librsvg)")
    magick = shutil.which("magick") if args.sidebar else None
    if args.sidebar and not magick:
        parser.error("--sidebar requires ImageMagick (brew install imagemagick)")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="glam-icon-", dir=args.output.parent) as temporary:
        root = Path(temporary)
        icons = root / "AppIcon.iconset"
        icons.mkdir()
        for points in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                pixels = str(points * scale)
                suffix = "@2x" if scale == 2 else ""
                target = icons / f"icon_{points}x{points}{suffix}.png"
                subprocess.run([renderer, "--width", pixels, "--height", pixels,
                                "--output", str(target), str(SOURCE)], check=True)
        subprocess.run(["iconutil", "-c", "icns", str(icons), "-o", str(args.output)], check=True)
        if args.preview:
            args.preview.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(icons / "icon_512x512@2x.png", args.preview)
        if args.sidebar:
            # The Dock needs transparent margins; the in-app tile fills its
            # existing 26pt slot. Both exports come from the same SVG geometry.
            svg = ET.parse(SOURCE)
            svg.getroot().set("viewBox", "96 96 832 832")
            cropped = root / "sidebar.svg"
            svg.write(cropped, encoding="utf-8", xml_declaration=True)
            png = root / "sidebar.png"
            subprocess.run([renderer, "--width", "128", "--height", "128",
                            "--output", str(png), str(cropped)], check=True)
            rgba = subprocess.check_output([magick, str(png), "-depth", "8", "RGBA:-"])
            if len(rgba) != 128 * 128 * 4:
                raise ValueError("Sidebar export must be 128 × 128 straight-alpha RGBA")
            args.sidebar.parent.mkdir(parents=True, exist_ok=True)
            args.sidebar.write_bytes(rgba)


if __name__ == "__main__":
    main()
